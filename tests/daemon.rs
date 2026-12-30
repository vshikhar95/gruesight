//! `playtrace daemon`: a live adapter per run behind a Unix socket; `act` falls back to replay.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");

fn game(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mock = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py");
    let toml = format!(
        "adapter = [\"python3\", {:?}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n",
        mock.to_str().unwrap()
    );
    fs::write(dir.join("playtrace.toml"), toml).unwrap();
    dir
}

fn pt(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn ok(args: &[&str]) -> String {
    let out = pt(args);
    assert!(
        out.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn new_run(g: &Path) -> String {
    ok(&["new", g.to_str().unwrap(), "--seed", "7"])
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string()
}

/// A run with a daemon; stops the daemon on drop, even when the test fails.
struct Served(String);
impl Served {
    fn new(g: &Path, extra: &[&str]) -> Served {
        let run = new_run(g);
        let mut args = vec!["daemon", "start", &run];
        args.extend(extra);
        let out = ok(&args);
        assert!(
            out.starts_with("daemon serving") && out.contains("at tick 0"),
            "{out}"
        );
        Served(run)
    }
}
impl Drop for Served {
    fn drop(&mut self) {
        let _ = pt(&["daemon", "stop", &self.0]);
    }
}

fn status(run: &str) -> (bool, String) {
    let out = pt(&["daemon", "status", run]);
    (out.status.success(), String::from_utf8(out.stdout).unwrap())
}

/// Idle exit has no reply to wait for and the daemon is detached (no handle to join), so the
/// only outside signal is the socket going away: bounded poll. `stop`/`quit` need none, since the
/// daemon removes its socket before replying.
fn wait_until_stopped(run: &str) {
    let t = Instant::now();
    while status(run).0 {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "daemon still running"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn file(run: &str, name: &str) -> String {
    fs::read_to_string(Path::new(run).join(name)).unwrap()
}

/// trace.jsonl without the header line (it carries the creation time).
fn events(run: &str) -> Vec<String> {
    file(run, "trace.jsonl")
        .lines()
        .skip(1)
        .map(String::from)
        .collect()
}

const SCRIPT: &[&str] = &[
    "hold right 40",
    "hold jump 1",
    "look",
    "hash",
    "wait 25",
    "look json",
    "layout",
    "hold right jump 15",
    "hash",
];

fn act(run: &str, cmd: &str) -> String {
    let mut args = vec!["act", run];
    args.extend(cmd.split(' '));
    ok(&args)
}

#[test]
fn daemon_acts_match_replay_acts() {
    let g = game("daemon_twin");
    let served = Served::new(&g, &[]);
    let twin = new_run(&g);
    assert_eq!(
        ok(&["daemon", "start", &served.0]).trim(),
        "already running"
    );
    for cmd in SCRIPT {
        assert_eq!(act(&served.0, cmd), act(&twin, cmd), "{cmd}");
    }
    assert_eq!(
        status(&served.0),
        (true, "running at tick 81\n".to_string())
    );
    for f in ["inputs.jsonl", "hashes.jsonl"] {
        assert_eq!(file(&served.0, f), file(&twin, f), "{f}");
    }
    assert_eq!(events(&served.0), events(&twin));
    assert!(events(&served.0).len() > 4);
    assert!(Path::new(&served.0).join("daemon.log").exists());
    // the run is intact: a plain replay verifies it
    assert!(ok(&["replay", &served.0]).starts_with("ok: replayed 81 ticks"));
}

#[test]
fn act_through_daemon_does_not_replay() {
    let g = game("daemon_speed");
    let served = Served::new(&g, &[]);
    let twin = new_run(&g);
    for r in [&served.0, &twin] {
        act(r, "hold right 20000");
    }
    let time = |r: &str| {
        let t = Instant::now();
        act(r, "look");
        t.elapsed()
    };
    let (fast, slow) = (time(&served.0), time(&twin));
    eprintln!("look after 20000 ticks: daemon {fast:?}, replay {slow:?}");
    assert!(
        fast * 3 < slow,
        "daemon {fast:?} should be far quicker than replay {slow:?}"
    );
}

#[test]
fn quit_through_daemon_closes_run_and_ends_daemon() {
    let g = game("daemon_quit");
    let served = Served::new(&g, &[]);
    act(&served.0, "hold right 10");
    assert_eq!(act(&served.0, "quit"), "closed\n");
    assert!(!status(&served.0).0, "socket is gone before the reply");
    let trace = events(&served.0);
    assert!(
        trace.last().unwrap().contains("\"run_end\"") && trace.last().unwrap().contains("quit")
    );
    let out = pt(&["act", &served.0, "look"]);
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("is closed"));
}

#[test]
fn stop_falls_back_to_replay() {
    let g = game("daemon_stop");
    let served = Served::new(&g, &[]);
    act(&served.0, "hold right 40");
    assert_eq!(ok(&["daemon", "stop", &served.0]).trim(), "stopped");
    assert_eq!(status(&served.0), (false, "not running\n".into()));
    assert!(act(&served.0, "hold right 10").starts_with("tick 50\n"));
    assert!(ok(&["replay", &served.0]).starts_with("ok: replayed 50 ticks"));
}

#[test]
fn usage_error_through_daemon_exits_2_and_records_nothing() {
    let g = game("daemon_usage");
    let served = Served::new(&g, &[]);
    act(&served.0, "hold right 10");
    let (inputs, hashes, trace) = (
        file(&served.0, "inputs.jsonl"),
        file(&served.0, "hashes.jsonl"),
        file(&served.0, "trace.jsonl"),
    );
    let out = pt(&["act", &served.0, "wait", "0"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).starts_with("error: tick count"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stdout.is_empty());
    assert_eq!(
        pt(&["act", &served.0, "hold", "nope", "1"]).status.code(),
        Some(2)
    );
    assert_eq!(
        (inputs, hashes, trace),
        (
            file(&served.0, "inputs.jsonl"),
            file(&served.0, "hashes.jsonl"),
            file(&served.0, "trace.jsonl")
        )
    );
    assert!(status(&served.0).0, "the daemon survives usage errors");
}

#[test]
fn ready_secs_is_accepted() {
    let g = game("daemon_ready");
    let _served = Served::new(&g, &["--ready-secs", "30"]);
}

#[test]
fn idle_timeout_ends_daemon() {
    let g = game("daemon_idle");
    let served = Served::new(&g, &["--idle-secs", "1"]);
    act(&served.0, "hold right 10");
    wait_until_stopped(&served.0);
    // left open, not closed: replay works and `act` falls back
    assert!(act(&served.0, "look").contains("You stand"));
    assert!(!events(&served.0).last().unwrap().contains("run_end"));
}

fn pt_env(args: &[&str], env: &[(&str, &str)]) -> Output {
    Command::new(BIN)
        .args(args)
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// SIGKILLs a process on drop, so a failing test leaks nothing.
struct KillOnDrop(i32);
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        // SAFETY: plain syscall; the pid is the daemon this test started.
        unsafe { libc::kill(self.0, libc::SIGKILL) };
    }
}

#[test]
fn idle_daemon_exits_after_its_workspace_is_deleted() {
    let (ws, run) = short_workspace_run("dm_ws_gone");
    let o = pt_env(
        &["daemon", "start", &run, "--idle-secs", "1"],
        &[("PLAYTRACE_WORKSPACE", ws.path().to_str().unwrap())],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let log = file(&run, "daemon.log");
    let pid: i32 = log
        .rsplit_once("(pid ")
        .unwrap()
        .1
        .split_once(')')
        .unwrap()
        .0
        .parse()
        .unwrap();
    let _kill = KillOnDrop(pid);
    drop(ws); // the socket goes with it
    let t = Instant::now();
    while alive(pid) {
        assert!(
            t.elapsed() < Duration::from_secs(15),
            "daemon {pid} still alive after its workspace was deleted"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn quit_the_store_refuses_does_not_say_closed() {
    let g = game("daemon_quit_fails");
    let run = new_run(&g);
    let o = pt_env(
        &["daemon", "start", &run],
        &[("PLAYTRACE_FAILPOINT", "close_error")],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    act(&run, "hold right 10");
    let o = pt(&["act", &run, "quit"]);
    assert!(
        !o.status.success(),
        "a quit whose close failed is a failure"
    );
    assert!(
        !String::from_utf8_lossy(&o.stdout).contains("closed"),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("close_error"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    // The run is still open, and the daemon is gone.
    wait_until_stopped(&run);
    assert!(act(&run, "look").contains("tick") || act(&run, "look").contains("You stand"));
}

// ---------------------------------------------------------------- the step protocol

use serde_json::{Value, json};

/// A game whose adapter takes `flags`, in its own folder.
fn game_with(name: &str, flags: &[&str]) -> PathBuf {
    let g = game(name);
    set_flags(&g, flags);
    g
}

fn set_flags(g: &Path, flags: &[&str]) {
    let mock = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py");
    let mut argv = vec![
        format!("{:?}", "python3"),
        format!("{:?}", mock.to_str().unwrap()),
    ];
    argv.extend(flags.iter().map(|f| format!("{f:?}")));
    fs::write(
        g.join("playtrace.toml"),
        format!(
            "adapter = [{}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n",
            argv.join(", ")
        ),
    )
    .unwrap();
}

/// A run created with a config holding `store_toml` (a `[store]` table).
fn new_run_cfg(g: &Path, store_toml: &str) -> String {
    let cfg = g.join("run.toml");
    fs::write(&cfg, store_toml).unwrap();
    ok(&[
        "new",
        g.to_str().unwrap(),
        "--seed",
        "7",
        "--config",
        cfg.to_str().unwrap(),
    ])
    .lines()
    .next()
    .unwrap()
    .strip_prefix("run ")
    .unwrap()
    .to_string()
}

fn start_env(run: &str, env: &[(&str, &str)]) -> Output {
    let o = pt_env(&["daemon", "start", run], env);
    assert!(
        o.status.success(),
        "daemon start: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    o
}

fn sock(run: &str) -> String {
    ok(&["daemon", "socket", run]).trim().to_string()
}

/// One request on the daemon's socket; `None` when no reply comes (the daemon died, or nobody listens).
fn raw(sock: &str, req: Value) -> Option<Value> {
    let mut s = UnixStream::connect(sock).ok()?;
    writeln!(s, "{req}").ok()?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).ok()?;
    serde_json::from_str(&line).ok()
}

fn step(sock: &str, prior: u64, action: &str) -> Value {
    raw(
        sock,
        json!({"op": "step", "prior_seq": prior, "action": action}),
    )
    .expect("the daemon replied")
}

fn db(g: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(g.join("runs/playtrace.db")).unwrap()
}

fn n_steps(g: &Path) -> i64 {
    db(g)
        .query_row("SELECT count(*) FROM steps", [], |r| r.get(0))
        .unwrap()
}

fn run_row(g: &Path) -> (u64, bool, Option<String>) {
    db(g)
        .query_row("SELECT head_seq, closed, end_reason FROM runs", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap()
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn wait_dead(pid: i32) {
    let t = Instant::now();
    while alive(pid) {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "process {pid} still alive"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn daemon_pid(sock: &str) -> i32 {
    raw(sock, json!({"op": "ping"})).unwrap()["pid"]
        .as_i64()
        .unwrap() as i32
}

/// Stops the run's daemon on drop.
struct StopOnDrop(String);
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        let _ = pt(&["daemon", "stop", &self.0]);
    }
}

#[test]
fn protocol_replies_have_the_documented_shapes() {
    let g = game("dm_shapes");
    let run = new_run(&g);
    let _stop = StopOnDrop(run.clone());
    ok(&["daemon", "start", &run]);
    let s = sock(&run);
    let head = raw(&s, json!({"op": "head"})).unwrap();
    assert_eq!(
        (
            head["head"].as_u64(),
            head["closed"].as_bool(),
            head["last"].is_null()
        ),
        (Some(0), Some(false), true),
        "{head}"
    );
    let r = step(&s, 0, "hold right 6");
    assert_eq!(
        (
            r["ok"].as_str(),
            r["seq"].as_u64(),
            r["tick_before"].as_u64(),
            r["tick_after"].as_u64(),
            r["closed"].as_bool()
        ),
        (Some("receipt"), Some(1), Some(0), Some(6), Some(false)),
        "{r}"
    );
    assert_eq!(r["action"], "hold right 6");
    assert!(r["text"].as_str().unwrap().starts_with("tick 6\n"), "{r}");
    assert!(
        !r["text"].as_str().unwrap().contains("closed"),
        "the word `closed` is rendered by the client, never stored: {r}"
    );
    let head = raw(&s, json!({"op": "head"})).unwrap();
    assert_eq!(head["last"]["seq"], 1);
    let v = raw(&s, json!({"op": "look"})).unwrap();
    assert_eq!(
        (v["ok"].as_str(), v["head"].as_u64(), v["closed"].as_bool()),
        (Some("view"), Some(1), Some(false)),
        "{v}"
    );
    assert!(v["text"].as_str().unwrap().contains("x="));
    // usage errors: nothing runs
    let u = step(&s, 1, "hold nope 3");
    assert_eq!(u["err"], "usage", "{u}");
    assert!(u["text"].as_str().unwrap().contains("unknown button"));
    let r = step(&s, 1, "look");
    assert_eq!(
        (
            r["err"].as_str(),
            r["text"]
                .as_str()
                .map(|t| t.contains("call the `look` tool"))
        ),
        (Some("usage"), Some(true)),
        "a read is not a step: {r}"
    );
    let r = step(&s, 1, "hash");
    assert!(
        r["text"]
            .as_str()
            .unwrap()
            .contains("is not available to you"),
        "hash has no tool: {r}"
    );
    let r = step(&s, 1, "quit");
    assert_eq!(
        (
            r["err"].as_str(),
            r["text"]
                .as_str()
                .map(|t| t.contains("`quit` is not an input"))
        ),
        (Some("usage"), Some(true)),
        "quit is a close, not a step: {r}"
    );
    // The three OP_* entries of the player-text table are the operator's wording of a request only a non-connector client of the socket can make (the connector builds
    // its own requests), so a player cannot reach them; this is where each is provoked, with its exact text.
    let said = |v: &Value| v["text"].as_str().unwrap_or_default().to_string();
    let r = raw(&s, json!({"op": "look", "read": "hold right 3"})).unwrap();
    assert_eq!(r["err"], "usage", "an input is not a read");
    assert!(
        said(&r).contains(
            "`hold right 3` is not a read; send an action as a `step`, and `quit` as a `close`"
        ),
        "OP_NOT_A_READ: {r}"
    );
    assert_eq!(
        raw(&s, json!({"op": "look", "read": "look foo"})).unwrap()["err"],
        "usage"
    );
    let r = raw(&s, json!({"op": "close", "reason": "step_budget"})).unwrap();
    assert_eq!(r["err"], "usage");
    assert!(
        said(&r).contains(
            "`close` ends a run for quit, closed_by_harness, turn_cap or player_stuck, not "
        ),
        "OP_CLOSE_REASON: {r}"
    );
    let r = raw(&s, json!({"op": "bogus"})).unwrap();
    assert_eq!(r["err"], "usage");
    assert!(
        said(&r).contains("error: bad request: "),
        "OP_BAD_REQUEST: {r}"
    );
    assert_eq!(n_steps(&g), 1);
    assert!(status(&run).0, "the daemon survives them all");
}

#[test]
fn retry_returns_saved_receipt() {
    let g = game("dm_retry");
    let run = new_run(&g);
    let _stop = StopOnDrop(run.clone());
    // The daemon commits the step and dies before it answers.
    start_env(&run, &[("PLAYTRACE_FAILPOINT", "abort_after_commit")]);
    let s = sock(&run);
    assert!(
        raw(
            &s,
            json!({"op": "step", "prior_seq": 0, "action": "hold right 6"})
        )
        .is_none(),
        "no reply: the daemon aborted"
    );
    assert_eq!(run_row(&g), (1, false, None), "the step is committed");
    // A new daemon is sent the same request and answers from the store; nothing runs twice.
    ok(&["daemon", "start", &run]);
    let again = step(&s, 0, "hold right 6");
    assert_eq!(
        (
            again["ok"].as_str(),
            again["seq"].as_u64(),
            again["tick_after"].as_u64()
        ),
        (Some("receipt"), Some(1), Some(6)),
        "{again}"
    );
    assert_eq!(n_steps(&g), 1);
    // spacing and the verb's case do not make it another step
    assert_eq!(step(&s, 0, "HOLD   right 6")["ok"], "receipt");
    assert_eq!(n_steps(&g), 1);
    // the next step goes on from there
    assert_eq!(step(&s, 1, "hold right 4")["seq"], 2);
}

#[test]
fn the_act_client_prints_the_saved_receipt_after_a_lost_reply() {
    let g = game("dm_lost");
    let run = new_run(&g);
    start_env(&run, &[("PLAYTRACE_FAILPOINT", "abort_after_commit")]);
    // `act` asked the daemon for the head, sent the step, and got no reply: it looks the step up before it replays.
    let o = pt(&["act", &run, "hold right 6"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(
        String::from_utf8_lossy(&o.stdout).starts_with("tick 6\n"),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    assert_eq!(n_steps(&g), 1, "the action ran once");
    assert_eq!(act(&run, "hold right 4").lines().next(), Some("tick 10"));
}

#[test]
fn same_prior_race_returns_one_receipt() {
    let g = game("dm_race");
    let run = new_run(&g);
    let _stop = StopOnDrop(run.clone());
    ok(&["daemon", "start", &run]);
    let s = sock(&run);
    let barrier = std::sync::Barrier::new(2);
    let got: Vec<Value> = std::thread::scope(|sc| {
        let hs: Vec<_> = (0..2)
            .map(|_| {
                sc.spawn(|| {
                    barrier.wait();
                    step(&s, 0, "hold right 30")
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(got[0], got[1], "both clients got the same receipt");
    assert_eq!(
        (got[0]["ok"].as_str(), got[0]["seq"].as_u64()),
        (Some("receipt"), Some(1))
    );
    assert_eq!(n_steps(&g), 1);
}

#[test]
fn other_action_at_same_prior_reports_head_moved() {
    let g = game("dm_moved");
    let run = new_run(&g);
    let _stop = StopOnDrop(run.clone());
    ok(&["daemon", "start", &run]);
    let s = sock(&run);
    step(&s, 0, "hold right 5");
    let m = step(&s, 0, "hold right 6");
    assert_eq!(
        (
            m["ok"].as_str(),
            m["head"].as_u64(),
            m["at_next"]["action"].as_str(),
            m["at_next"]["seq"].as_u64()
        ),
        (Some("head_moved"), Some(1), Some("hold right 5"), Some(1)),
        "{m}"
    );
    assert_eq!(n_steps(&g), 1, "the other action did not run");
}

#[test]
fn stale_sequence_is_refused() {
    let g = game("dm_stale");
    let run = new_run(&g);
    let _stop = StopOnDrop(run.clone());
    ok(&["daemon", "start", &run]);
    let s = sock(&run);
    let r = step(&s, 5, "hold right 5");
    assert_eq!(
        (r["err"].as_str(), r["head"].as_u64()),
        (Some("stale_sequence"), Some(0)),
        "{r}"
    );
    assert_eq!(n_steps(&g), 0);
    assert_eq!(
        act(&run, "wait 1").lines().next(),
        Some("tick 1"),
        "and the run is untouched"
    );
}

#[test]
fn retry_of_budget_step_returns_receipt() {
    let g = game("dm_budget");
    let run = new_run_cfg(&g, "[store]\nstep_budget = 1\n");
    ok(&["daemon", "start", &run]);
    let s = sock(&run);
    let first = step(&s, 0, "hold right 6");
    assert_eq!(
        (
            first["ok"].as_str(),
            first["closed"].as_bool(),
            first["end_reason"].as_str()
        ),
        (Some("receipt"), Some(true), Some("step_budget")),
        "{first}"
    );
    wait_until_stopped(&run); // the run is closed: the daemon is done
    // The reply was "lost": a daemon started on the closed run (lock and database, no engine) answers the resend.
    let _stop = StopOnDrop(run.clone());
    ok(&["daemon", "start", &run]);
    let again = step(&s, 0, "hold right 6");
    assert_eq!(
        again, first,
        "the same receipt, closed flag and reason included"
    );
    let other = step(&s, 1, "hold right 3");
    assert_eq!(
        (
            other["err"].as_str(),
            other["end_reason"].as_str(),
            other["last"]["seq"].as_u64()
        ),
        (Some("run_closed"), Some("step_budget"), Some(1)),
        "{other}"
    );
    // The closed word is the client's, from the flag: the same text the first act would have printed.
    let g2 = game("dm_budget2");
    let run2 = new_run_cfg(&g2, "[store]\nstep_budget = 1\n");
    let printed = act(&run2, "hold right 6");
    assert!(
        printed.ends_with("closed\n") && !first["text"].as_str().unwrap().contains("closed"),
        "{printed}"
    );
    assert_eq!(
        printed,
        format!("{}closed\n", first["text"].as_str().unwrap())
    );
}

#[test]
fn restart_keeps_run_closed() {
    let g = game("dm_restart");
    let run = new_run(&g);
    act(&run, "hold right 5");
    assert_eq!(act(&run, "quit"), "closed\n");
    let _stop = StopOnDrop(run.clone());
    ok(&["daemon", "start", &run]); // a closed run can be served: lookups and `head` only
    let s = sock(&run);
    let head = raw(&s, json!({"op": "head"})).unwrap();
    assert_eq!(
        (
            head["closed"].as_bool(),
            head["end_reason"].as_str(),
            head["head"].as_u64()
        ),
        (Some(true), Some("quit"), Some(1)),
        "{head}"
    );
    let r = step(&s, 1, "hold right 5");
    assert_eq!(
        (r["err"].as_str(), r["end_reason"].as_str()),
        (Some("run_closed"), Some("quit")),
        "{r}"
    );
    assert_eq!(raw(&s, json!({"op": "look"})).unwrap()["err"], "run_closed");
    assert_eq!(n_steps(&g), 1);
    let c = raw(&s, json!({"op": "close", "reason": "quit"})).unwrap();
    assert_eq!(
        (c["closed"].as_bool(), c["already"].as_bool()),
        (Some(true), Some(true)),
        "{c}"
    );
}

#[test]
fn reads_make_no_step() {
    let g = game("dm_reads");
    let run = new_run(&g);
    let _stop = StopOnDrop(run.clone());
    ok(&["daemon", "start", &run]);
    let s = sock(&run);
    step(&s, 0, "hold right 5");
    let before: Vec<String> = ["inputs.jsonl", "trace.jsonl", "hashes.jsonl"]
        .iter()
        .map(|f| file(&run, f))
        .collect();
    let counts = |g: &Path| -> (i64, i64, i64) {
        db(g).query_row("SELECT (SELECT count(*) FROM steps), (SELECT count(*) FROM hashes), (SELECT count(*) FROM events)", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap()
    };
    let c0 = counts(&g);
    for read in ["look", "look json", "hash", "layout", "help"] {
        let v = raw(&s, json!({"op": "look", "read": read})).unwrap();
        assert_eq!(
            (v["ok"].as_str(), v["head"].as_u64()),
            (Some("view"), Some(1)),
            "{read}: {v}"
        );
    }
    assert_eq!(counts(&g), c0);
    let after: Vec<String> = ["inputs.jsonl", "trace.jsonl", "hashes.jsonl"]
        .iter()
        .map(|f| file(&run, f))
        .collect();
    assert_eq!(before, after, "reads append nothing");
    assert_eq!(raw(&s, json!({"op": "head"})).unwrap()["head"], 1);
}

#[test]
fn engine_holder_holds_lock() {
    let g = game("dm_holds");
    let run = new_run(&g);
    let _stop = StopOnDrop(run.clone());
    ok(&["daemon", "start", &run]);
    let s = sock(&run);
    for i in 0..4 {
        step(&s, i, "hold right 3");
        raw(&s, json!({"op": "look"})).unwrap();
    }
    // The daemon opened the run's lock file once, for its whole life.
    assert_eq!(raw(&s, json!({"op": "ping"})).unwrap()["lock_opens"], 1);
    // And it holds it: nobody else can take the run.
    let id = fs::read_to_string(Path::new(&run).join("run.id"))
        .unwrap()
        .trim()
        .to_string();
    let lock = g.join("runs/locks").join(format!("{id}.lock"));
    let f = fs::OpenOptions::new().append(true).open(&lock).unwrap();
    use std::os::fd::AsRawFd;
    // SAFETY: the descriptor is valid for the whole call.
    let got = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    assert_eq!(got, -1, "the lock is held while the daemon serves");
    drop(f);
    // The adapter child did not inherit it: killing the daemon frees it even while the adapter lives (see lock_free_after_daemon_kill).
}

#[test]
fn second_daemon_becomes_client() {
    let g = game("dm_second");
    let run = new_run(&g);
    let _stop = StopOnDrop(run.clone());
    ok(&["daemon", "start", &run]);
    // A second `serve` finds the lock held: its own exit status and one line, and it never touches the run.
    let o = pt(&["daemon", "serve", &run]);
    assert_eq!(
        o.status.code(),
        Some(75),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("already served"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("playtrace daemon stop"),
        "the message says how to stop the holder: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&o.stderr).lines().count(), 1);
    // The join itself, deterministically: a slow replay keeps the first daemon from binding while the second starts.
    let g2 = game("dm_join");
    let run3 = new_run_cfg(&g2, "[store]\nrebuild_secs = 60\n");
    act(&run3, "hold right 600");
    set_flags(&g2, &["--step-delay-ms", "120"]); // replaying 20 chunks now takes about 2.4 s
    let _stop3 = StopOnDrop(run3.clone());
    let first = Command::new(BIN)
        .args(["daemon", "start", &run3])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(800)); // it holds the lock and is replaying; nothing answers yet
    assert!(!status(&run3).0, "the first daemon has not bound yet");
    let t = Instant::now();
    let second = pt(&["daemon", "start", &run3]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(
        t.elapsed() > Duration::from_millis(500),
        "the second starter waited for the first daemon: {:?}",
        t.elapsed()
    );
    assert!(
        String::from_utf8_lossy(&second.stdout).starts_with("daemon serving")
            && String::from_utf8_lossy(&second.stdout).contains("at tick 600"),
        "{}",
        String::from_utf8_lossy(&second.stdout)
    );
    let first = first.wait_with_output().unwrap();
    assert!(
        first.status.success() && String::from_utf8_lossy(&first.stdout).contains("at tick 600"),
        "{}",
        String::from_utf8_lossy(&first.stdout)
    );
    let pid = daemon_pid(&sock(&run3));
    assert!(alive(pid), "one daemon answers");
    // Two starters racing on a fresh run: both succeed, one daemon serves.
    let run2 = new_run(&g);
    let _stop2 = StopOnDrop(run2.clone());
    let spawn = || {
        Command::new(BIN)
            .args(["daemon", "start", &run2])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let (a, b) = (spawn(), spawn());
    for o in [a.wait_with_output().unwrap(), b.wait_with_output().unwrap()] {
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let out = String::from_utf8_lossy(&o.stdout);
        assert!(
            out.starts_with("daemon serving") || out.starts_with("already running"),
            "{out}"
        );
    }
    let s2 = sock(&run2);
    assert_eq!(step(&s2, 0, "hold right 3")["ok"], "receipt");
    assert_eq!(n_steps(&g), 1);
}

/// A hung adapter game: wedges when it steps to tick 25, with a child of its own.
fn wedged_game(name: &str) -> (PathBuf, PathBuf) {
    let pidfile = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.pid"));
    let _ = fs::remove_file(&pidfile);
    let _ = fs::remove_file(format!("{}.child", pidfile.display()));
    (
        game_with(
            name,
            &["--hang-at", "25", "--pid-file", pidfile.to_str().unwrap()],
        ),
        pidfile,
    )
}

fn assert_killed_and_closed(
    g: &Path,
    run: &str,
    r: &Value,
    started: Instant,
    pidfile: &Path,
    daemon: i32,
) {
    assert_eq!(
        (
            r["err"].as_str(),
            r["end_reason"].as_str(),
            r["during_call"].as_bool()
        ),
        (Some("run_closed"), Some("adapter_failed"), Some(true)),
        "{r}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "the run closed within the deadline (5 s), not after the hang: {:?}",
        started.elapsed()
    );
    assert!(
        r["message"].as_str().unwrap().contains("step deadline"),
        "{r}"
    );
    let (_, closed, reason) = run_row(g);
    assert_eq!((closed, reason.as_deref()), (true, Some("adapter_failed")));
    // The whole process group went: the adapter's own child too.
    let child: i32 = fs::read_to_string(format!("{}.child", pidfile.display()))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    wait_dead(child);
    // The daemon answered and exited by itself, and left no panic behind.
    wait_dead(daemon);
    assert!(
        !file(run, "daemon.log").contains("panicked"),
        "{}",
        file(run, "daemon.log")
    );
    // The run directory is the projection: it ends with the failure and equals the export.
    let out = tempfile::tempdir().unwrap();
    let e = out.path().join("e");
    ok(&["export", run, e.to_str().unwrap()]);
    for f in ["inputs.jsonl", "trace.jsonl", "hashes.jsonl"] {
        assert_eq!(file(run, f), fs::read_to_string(e.join(f)).unwrap(), "{f}");
    }
    assert!(
        file(run, "trace.jsonl")
            .lines()
            .last()
            .unwrap()
            .contains("adapter_error")
    );
}

#[test]
fn wedged_adapter_closes_run() {
    let (g, pidfile) = wedged_game("dm_wedged");
    let run = new_run_cfg(&g, "[store]\nstep_deadline_secs = 5\n");
    ok(&["daemon", "start", &run]);
    let s = sock(&run);
    let daemon = daemon_pid(&s);
    assert_eq!(step(&s, 0, "hold right 20")["seq"], 1);
    let started = Instant::now();
    let r = step(&s, 1, "hold right 20"); // wedges at tick 25
    assert_killed_and_closed(&g, &run, &r, started, &pidfile, daemon);
    assert_eq!(r["last"]["seq"], 1, "the run's last receipt rides along");
    assert_eq!(n_steps(&g), 1, "nothing of the wedged step is stored");
    assert_eq!(run_row(&g).0, 1);
}

#[test]
fn deadline_kill_rolls_back_partial_action() {
    let (g, pidfile) = wedged_game("dm_wedged_partial");
    let run = new_run_cfg(&g, "[store]\nstep_deadline_secs = 5\n");
    ok(&["daemon", "start", &run]);
    let s = sock(&run);
    let daemon = daemon_pid(&s);
    let started = Instant::now();
    // Input 1 (ticks 0 to 10) runs; input 2 wedges at tick 25.
    let r = step(&s, 0, "hold right 10; hold right 20; wait 5");
    assert_killed_and_closed(&g, &run, &r, started, &pidfile, daemon);
    assert_eq!((n_steps(&g), run_row(&g).0), (0, 0));
    let inputs: i64 = db(&g)
        .query_row("SELECT count(*) FROM inputs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(inputs, 0, "input 1's rows are gone");
    assert_eq!(
        file(&run, "inputs.jsonl"),
        "",
        "and its records in the files"
    );
}

#[test]
fn the_kill_cannot_race_a_commit_that_landed() {
    // The fence passes at once; the commit then takes longer than the deadline (a 6 s sleep, deadline 3 s).
    let g = game("dm_fence_after");
    let run = new_run_cfg(&g, "[store]\nstep_deadline_secs = 3\n");
    let _stop = StopOnDrop(run.clone());
    start_env(&run, &[("PLAYTRACE_FAILPOINT", "slow_after_fence")]);
    let s = sock(&run);
    let t = Instant::now();
    let r = step(&s, 0, "hold right 6");
    assert!(
        t.elapsed() > Duration::from_millis(5000),
        "the failpoint slept"
    );
    assert_eq!(
        (r["ok"].as_str(), r["seq"].as_u64()),
        (Some("receipt"), Some(1)),
        "the step stands and its receipt is the reply: {r}"
    );
    assert_eq!(run_row(&g), (1, false, None));
    // The adapter was not killed: the daemon serves on.
    assert_eq!(step(&s, 1, "hold right 4")["seq"], 2);
    assert!(status(&run).0);
}

#[test]
fn the_kill_that_comes_first_wins_the_fence() {
    // The call is done and sealed, then sits for 6 s before the fence; the deadline (3 s) passes first.
    let g = game("dm_fence_before");
    let run = new_run_cfg(&g, "[store]\nstep_deadline_secs = 3\n");
    start_env(&run, &[("PLAYTRACE_FAILPOINT", "slow_before_fence")]);
    let s = sock(&run);
    let daemon = daemon_pid(&s);
    let r = step(&s, 0, "hold right 6");
    assert_eq!(
        (
            r["err"].as_str(),
            r["end_reason"].as_str(),
            r["during_call"].as_bool()
        ),
        (Some("run_closed"), Some("adapter_failed"), Some(true)),
        "{r}"
    );
    assert_eq!(
        (n_steps(&g), run_row(&g).0, run_row(&g).1),
        (0, 0, true),
        "nothing was committed"
    );
    wait_dead(daemon);
}

#[test]
fn lock_free_after_daemon_kill() {
    let pidfile = Path::new(env!("CARGO_TARGET_TMPDIR")).join("dm_killed.pid");
    let g = game_with(
        "dm_killed",
        &["--linger", "--pid-file", pidfile.to_str().unwrap()],
    );
    let run = new_run(&g);
    ok(&["daemon", "start", &run]);
    let s = sock(&run);
    let adapter: i32 = fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let daemon = daemon_pid(&s);
    assert_eq!(step(&s, 0, "hold right 5")["seq"], 1);
    // SAFETY: a SIGKILL to the daemon we started.
    unsafe { libc::kill(daemon, libc::SIGKILL) };
    wait_dead(daemon);
    assert!(
        alive(adapter),
        "the adapter outlives its daemon (it lingers)"
    );
    // The lock is free although the adapter lives: a new holder takes the run at once (the one-shot waits 60 s).
    let t = Instant::now();
    assert_eq!(act(&run, "hold right 3").lines().next(), Some("tick 8"));
    assert!(t.elapsed() < Duration::from_secs(30), "{:?}", t.elapsed());
    // SAFETY: cleanup of the lingering adapter.
    unsafe { libc::kill(adapter, libc::SIGKILL) };
}

#[test]
fn clients_take_no_run_lock() {
    let g = game("dm_clients");
    let run = new_run(&g);
    let _stop = StopOnDrop(run.clone());
    ok(&["daemon", "start", &run]);
    let t = Instant::now();
    ok(&["act", &run, "hold right 5"]);
    ok(&["act", &run, "look"]);
    ok(&[
        "save-note",
        "--run",
        &run,
        "--notebook",
        g.join("nb.jsonl").to_str().unwrap(),
        "pit at 12",
    ]);
    ok(&["fork", &run, "--at", "3"]);
    assert_eq!(ok(&["daemon", "status", &run]), "running at tick 5\n");
    assert!(
        t.elapsed() < Duration::from_secs(20),
        "none of them waited for the daemon's lock: {:?}",
        t.elapsed()
    );
}

#[test]
fn sigkill_after_engine_step_leaves_head() {
    let g = game("dm_sigkill");
    let run = new_run(&g);
    let _stop = StopOnDrop(run.clone());
    ok(&["daemon", "start", &run]);
    let s = sock(&run);
    assert_eq!(step(&s, 0, "hold right 6")["seq"], 1);
    ok(&["daemon", "stop", &run]);
    // The daemon dies between the engine's step (files appended) and the commit.
    start_env(
        &run,
        &[("PLAYTRACE_FAILPOINT", "after_append_before_commit")],
    );
    assert!(
        raw(
            &s,
            json!({"op": "step", "prior_seq": 1, "action": "hold right 9"})
        )
        .is_none()
    );
    assert_eq!(run_row(&g).0, 1, "the head did not move");
    assert_eq!(
        file(&run, "inputs.jsonl").lines().count(),
        2,
        "the files are ahead of the database"
    );
    // A new daemon serves the run at the unchanged head, with the files rebuilt from the store.
    ok(&["daemon", "start", &run]);
    assert_eq!(raw(&s, json!({"op": "head"})).unwrap()["head"], 1);
    let out = tempfile::tempdir().unwrap();
    let e = out.path().join("e");
    ok(&["export", &run, e.to_str().unwrap()]);
    for f in ["inputs.jsonl", "trace.jsonl", "hashes.jsonl"] {
        assert_eq!(file(&run, f), fs::read_to_string(e.join(f)).unwrap(), "{f}");
    }
    assert_eq!(
        step(&s, 1, "hold right 9")["seq"],
        2,
        "the lost step is a new step"
    );
}

#[test]
fn rebuild_has_its_own_budget() {
    let g = game("dm_rebuild");
    // A deadline of 2 s and a rebuild budget of 60 s.
    let run = new_run_cfg(&g, "[store]\nstep_deadline_secs = 2\nrebuild_secs = 60\n");
    act(&run, "hold right 600"); // 20 hash chunks, played fast
    // Now the game is slow: 250 ms per step call, so replaying 600 ticks takes over 4 s, longer than the deadline.
    set_flags(&g, &["--step-delay-ms", "250"]);
    let t = Instant::now();
    let _stop = StopOnDrop(run.clone());
    let out = ok(&["daemon", "start", &run]);
    assert!(out.contains("at tick 600"), "{out}");
    assert!(
        t.elapsed() > Duration::from_millis(2500),
        "the replay really was slower than the step deadline: {:?}",
        t.elapsed()
    );
    // The deadline is armed per call, not during the replay: the daemon serves, and a normal step is under it.
    assert_eq!(act(&run, "hold right 30").lines().next(), Some("tick 630"));
    assert!(status(&run).0);
}

/// `StopOnDrop` for a run whose workspace is named by PLAYTRACE_WORKSPACE (run, workspace). Declare it after the
/// workspace's TempDir, so it drops first.
struct StopInWorkspace(String, String);
impl Drop for StopInWorkspace {
    fn drop(&mut self) {
        let _ = pt_env(
            &["daemon", "stop", &self.0],
            &[("PLAYTRACE_WORKSPACE", &self.1)],
        );
    }
}

#[test]
fn long_workspace_path_socket_fits() {
    let g = game("dm_long");
    let mut ws = Path::new(env!("CARGO_TARGET_TMPDIR")).join("dm_long_workspace");
    let _ = fs::remove_dir_all(&ws);
    for _ in 0..4 {
        ws = ws.join("a-deliberately-long-directory-name-so-the-path-is-long");
    }
    fs::create_dir_all(&ws).unwrap();
    assert!(ws.as_os_str().len() > 200);
    let env = [("PLAYTRACE_WORKSPACE", ws.to_str().unwrap())];
    let o = pt_env(&["workspace", "init"], &env);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let o = pt_env(&["new", g.to_str().unwrap(), "--seed", "7"], &env);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let run = String::from_utf8_lossy(&o.stdout)
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let path = String::from_utf8_lossy(&pt_env(&["daemon", "socket", &run], &env).stdout)
        .trim()
        .to_string();
    assert!(path.len() <= 103, "{} bytes: {path}", path.len());
    assert!(
        path.starts_with("/tmp/playtrace-sockets-"),
        "a workspace path too long for a socket name falls back to /tmp: {path}"
    );
    assert!(path.rsplit('/').next().unwrap().starts_with("pt-") && path.ends_with(".sock"));
    let _stop = StopInWorkspace(run.clone(), ws.to_str().unwrap().into());
    let o = pt_env(&["daemon", "start", &run], &env);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let o = pt_env(&["act", &run, "hold right 5"], &env);
    assert!(
        String::from_utf8_lossy(&o.stdout).starts_with("tick 5\n"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&pt_env(&["daemon", "status", &run], &env).stdout),
        "running at tick 5\n"
    );
    // With the variable set the workspace does not depend on the game: a symlink to the run, placed where no game can
    // be found, still reaches its daemon (the relay calls `daemon status` and `stop` with no `--game`).
    let elsewhere = tempfile::tempdir().unwrap();
    let link = elsewhere.path().join("linked-run");
    std::os::unix::fs::symlink(&run, &link).unwrap();
    assert_eq!(
        String::from_utf8_lossy(
            &pt_env(&["daemon", "status", link.to_str().unwrap()], &env).stdout
        ),
        "running at tick 5\n"
    );
}

/// A run in a workspace of a SHORT path (a fresh directory under /tmp), so its sockets fit in `<workspace>/sockets`; the workspace is named by PLAYTRACE_WORKSPACE.
fn short_workspace_run(name: &str) -> (tempfile::TempDir, String) {
    let ws = tempfile::Builder::new()
        .prefix("pt")
        .tempdir_in("/tmp")
        .unwrap(); // short by construction: a long TMPDIR cannot push the sockets to the fallback
    let w = ws.path().to_str().unwrap();
    assert!(
        pt_env(&["workspace", "init"], &[("PLAYTRACE_WORKSPACE", w)])
            .status
            .success()
    );
    let o = pt_env(
        &["new", game(name).to_str().unwrap(), "--seed", "7"],
        &[("PLAYTRACE_WORKSPACE", w)],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let run = String::from_utf8_lossy(&o.stdout)
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    (ws, run)
}

#[test]
fn socket_directory_ignores_tmpdir_and_xdg_runtime_dir() {
    // The relay starts the daemon with its own environment and a player's connector runs with a scrubbed one: both must
    // name the same socket, so no environment variable may move it.
    let (ws, run) = short_workspace_run("dm_env_free");
    let wsp = fs::canonicalize(ws.path()).unwrap();
    let wsv = ws.path().to_str().unwrap();
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (ta, xb) = (a.path().to_str().unwrap(), b.path().to_str().unwrap());
    let a_env = [
        ("PLAYTRACE_WORKSPACE", wsv),
        ("TMPDIR", ta),
        ("XDG_RUNTIME_DIR", ta),
    ];
    let b_env = [("PLAYTRACE_WORKSPACE", wsv), ("TMPDIR", xb)]; // XDG_RUNTIME_DIR unset
    let sock_of = |env: &[(&str, &str)]| {
        String::from_utf8_lossy(&pt_env(&["daemon", "socket", &run], env).stdout)
            .trim()
            .to_string()
    };
    let sock = sock_of(&a_env);
    assert_eq!(sock, sock_of(&b_env));
    assert_eq!(sock, sock_of(&[("PLAYTRACE_WORKSPACE", wsv)]));
    // `ws/.` names the same directory as `ws`
    assert_eq!(
        sock,
        sock_of(&[("PLAYTRACE_WORKSPACE", &format!("{wsv}/."))])
    );
    assert_eq!(
        Path::new(&sock).parent().unwrap(),
        wsp.join("sockets"),
        "a short workspace path keeps its sockets in <workspace>/sockets"
    );
    let _stop = StopInWorkspace(run.clone(), wsv.into());
    let o = pt_env(&["daemon", "start", &run], &a_env);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let o = pt_env(&["daemon", "status", &run], &b_env);
    assert_eq!(String::from_utf8_lossy(&o.stdout), "running at tick 0\n");
}

#[test]
fn a_sockets_directory_that_is_not_private_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let (ws, run) = short_workspace_run("dm_sockets_dir");
    let w = ws.path().to_str().unwrap();
    let dir = fs::canonicalize(ws.path()).unwrap().join("sockets");
    let pt = |a: &[&str]| pt_env(a, &[("PLAYTRACE_WORKSPACE", w)]);
    let _stop = StopInWorkspace(run.clone(), w.into());
    // group-writable
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o770)).unwrap();
    let o = pt(&["daemon", "start", &run]);
    assert!(
        !o.status.success()
            && String::from_utf8_lossy(&o.stderr).contains("is not a private directory"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    // a symlink to a private directory
    fs::remove_dir(&dir).unwrap();
    let real = ws.path().join("elsewhere");
    fs::create_dir(&real).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink(&real, &dir).unwrap();
    let o = pt(&["daemon", "start", &run]);
    assert!(
        !o.status.success()
            && String::from_utf8_lossy(&o.stderr).contains("is not a private directory"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    fs::remove_file(&dir).unwrap();
    let o = pt(&["daemon", "start", &run]); // a missing directory is created
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn socket_name_is_stable_and_keyed_by_workspace_and_run_id() {
    let g = game("dm_name");
    let run = new_run(&g);
    let name = |o: Output| {
        String::from_utf8_lossy(&o.stdout)
            .trim()
            .rsplit('/')
            .next()
            .unwrap()
            .to_string()
    };
    let a = name(pt(&["daemon", "socket", &run]));
    // Not the run directory's path: a symlink to it names the same socket.
    let link = Path::new(env!("CARGO_TARGET_TMPDIR")).join("dm_name_link");
    let _ = fs::remove_file(&link);
    std::os::unix::fs::symlink(&run, &link).unwrap();
    assert_eq!(
        name(pt(&[
            "daemon",
            "socket",
            link.to_str().unwrap(),
            "--game",
            g.to_str().unwrap()
        ])),
        a
    );
    // ... also with no `--game` (a link in the game's folder tree is found from its real path), and `status` and
    // `stop` reach a live daemon through it, as the relay calls them
    let _stop = StopOnDrop(run.clone());
    ok(&["daemon", "start", &run]);
    assert_eq!(name(pt(&["daemon", "socket", link.to_str().unwrap()])), a);
    assert_eq!(
        ok(&["daemon", "status", link.to_str().unwrap()]),
        "running at tick 0\n"
    );
    assert_eq!(
        ok(&["daemon", "stop", link.to_str().unwrap()]).trim(),
        "stopped"
    );
    // sha256(realpath(workspace) + run id), first 16 hex.
    let ws = fs::canonicalize(g.join("runs")).unwrap();
    let id = fs::read_to_string(Path::new(&run).join("run.id"))
        .unwrap()
        .trim()
        .to_string();
    let want = ok(&["daemon", "socket", &run]);
    assert!(
        want.trim().ends_with(&format!(
            "pt-{}.sock",
            &sha256_hex(format!("{}{}", ws.display(), id).as_bytes())[..16]
        )),
        "{want}"
    );
}

fn sha256_hex(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

#[test]
fn close_through_the_daemon() {
    let g = game("dm_close");
    let run = new_run(&g);
    ok(&["daemon", "start", &run]);
    act(&run, "hold right 5");
    let t = Instant::now();
    ok(&["close", &run, "--reason", "closed_by_harness"]);
    assert!(
        t.elapsed() < Duration::from_secs(20),
        "the daemon closed it; no 60 s wait for its lock: {:?}",
        t.elapsed()
    );
    wait_until_stopped(&run);
    let c: Value = serde_json::from_str(&ok(&["run-counts", &run])).unwrap();
    assert_eq!(
        (c["end_reason"].as_str(), c["steps"].as_u64()),
        (Some("closed_by_harness"), Some(1)),
        "{c}"
    );
    assert_eq!(run_row(&g), (1, true, Some("closed_by_harness".into())));
}

#[test]
fn run_counts_accepts_a_run_directory() {
    let g = game("dm_counts_dir");
    let run = new_run(&g);
    act(&run, "hold right 5");
    act(&run, "wait 3");
    act(&run, "quit");
    let by_dir: Value = serde_json::from_str(&ok(&["run-counts", &run])).unwrap();
    // by id, with the workspace named by the variable (as before)
    let id = fs::read_to_string(Path::new(&run).join("run.id"))
        .unwrap()
        .trim()
        .to_string();
    let o = pt_env(
        &["run-counts", &id],
        &[("PLAYTRACE_WORKSPACE", g.join("runs").to_str().unwrap())],
    );
    let by_id: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(by_dir, by_id);
    assert_eq!(by_dir["steps"], 2);
    // export takes a directory too, and its sha is the counts' run_sha256
    let out = tempfile::tempdir().unwrap();
    let sha = ok(&["export", &run, out.path().join("e").to_str().unwrap()]);
    assert_eq!(sha.trim(), by_dir["run_sha256"].as_str().unwrap());
}

#[test]
fn the_smoke_three_steps_a_resend_and_the_counts() {
    let g = game("dm_smoke");
    let run = new_run(&g);
    ok(&["daemon", "start", &run]);
    let s = sock(&run);
    let r1 = step(&s, 0, "hold right 5");
    let r2 = step(&s, 1, "wait 3");
    let r3 = step(&s, 2, "hold right 4");
    assert_eq!(
        [&r1, &r2, &r3].map(|r| r["seq"].as_u64().unwrap()),
        [1, 2, 3]
    );
    assert_eq!(
        step(&s, 2, "hold right 4"),
        r3,
        "the resend is the saved receipt"
    );
    ok(&["close", &run, "--reason", "closed_by_harness"]);
    let c: Value = serde_json::from_str(&ok(&["run-counts", &run])).unwrap();
    assert_eq!(
        (c["steps"].as_u64(), c["ticks"].as_u64()),
        (Some(3), Some(12)),
        "{c}"
    );
    let sha = c["run_sha256"].as_str().unwrap();
    assert!(
        sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
        "{sha}"
    );
}

#[test]
fn workspace_check_lists_and_closes_orphans() {
    let g = game("dm_orphans");
    let good = new_run(&g);
    let orphan = new_run(&g);
    let orphan_id = fs::read_to_string(Path::new(&orphan).join("run.id"))
        .unwrap()
        .trim()
        .to_string();
    // A run being created right now has a row and no run.id for a moment: a fresh one is never closed.
    fs::remove_file(Path::new(&orphan).join("run.id")).unwrap();
    let runs = g.join("runs");
    let runs = runs.to_str().unwrap();
    let out = ok(&["workspace", "check", "--runs", runs, "--close-orphans"]);
    assert!(out.contains("created less than 5 minutes ago"), "{out}");
    assert!(!run_row_of(&g, &orphan_id).0, "a young orphan is left open");
    fs::write(Path::new(&orphan).join("run.id"), format!("{orphan_id}\n")).unwrap();
    db(&g)
        .execute(
            "UPDATE runs SET created_at = '2020-01-01T00:00:00.000Z' WHERE id = ?1",
            [&orphan_id],
        )
        .unwrap();
    // A crash between the row and the first projection: the row is open, its directory has no run.id.
    fs::remove_file(Path::new(&orphan).join("run.id")).unwrap();
    let out = ok(&["workspace", "check", "--runs", runs]);
    assert!(
        out.contains(&format!("orphan {orphan_id} "))
            && !out.contains(
                &fs::read_to_string(Path::new(&good).join("run.id"))
                    .unwrap()
                    .trim()
                    .to_string()
            ),
        "{out}"
    );
    assert!(out.contains("2 open run(s), 1 orphan(s)"), "{out}");
    assert!(!run_row_of(&g, &orphan_id).0, "read-only by default");
    let out = ok(&["workspace", "check", "--runs", runs, "--close-orphans"]);
    assert!(out.contains("closed (closed_by_harness)"), "{out}");
    assert_eq!(
        run_row_of(&g, &orphan_id),
        (true, Some("closed_by_harness".to_string()))
    );
    // A run somebody holds is left alone.
    let held = new_run(&g);
    let held_id = fs::read_to_string(Path::new(&held).join("run.id"))
        .unwrap()
        .trim()
        .to_string();
    db(&g)
        .execute(
            "UPDATE runs SET created_at = '2020-01-01T00:00:00.000Z' WHERE id = ?1",
            [&held_id],
        )
        .unwrap();
    let lock = {
        let ws = fs::canonicalize(runs).unwrap();
        let f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(ws.join("locks").join(format!("{held_id}.lock")))
            .unwrap();
        use std::os::fd::AsRawFd;
        // SAFETY: valid descriptor.
        assert_eq!(
            unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        f
    };
    fs::remove_file(Path::new(&held).join("run.id")).unwrap();
    let out = ok(&["workspace", "check", "--runs", runs, "--close-orphans"]);
    assert!(out.contains("held by another process, left open"), "{out}");
    assert!(!run_row_of(&g, &held_id).0);
    drop(lock);
    // Without folders to look in the command refuses to guess.
    assert!(!pt(&["workspace", "check"]).status.success());
}

fn run_row_of(g: &Path, id: &str) -> (bool, Option<String>) {
    db(g)
        .query_row(
            "SELECT closed, end_reason FROM runs WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
}

#[test]
fn a_fork_keeps_its_parents_deadline() {
    let (g, pidfile) = wedged_game("dm_fork_deadline");
    let run = new_run_cfg(&g, "[store]\nstep_deadline_secs = 5\n");
    act(&run, "hold right 5");
    let child = ok(&["fork", &run, "--at", "5"])
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    assert!(
        Path::new(&child).join("config.toml").exists(),
        "the fork carries its parent's config copy"
    );
    ok(&["daemon", "start", &child]);
    let s = sock(&child);
    let daemon = daemon_pid(&s);
    let started = Instant::now();
    let r = step(&s, 1, "hold right 30"); // the fork inherited step 1; this one wedges at tick 25: the 5 s deadline, not the 300 s default
    assert_eq!(
        (r["err"].as_str(), r["during_call"].as_bool()),
        (Some("run_closed"), Some(true)),
        "{r}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "{:?}",
        started.elapsed()
    );
    wait_dead(daemon);
    let _ = pidfile;
}

#[test]
fn a_starter_does_not_wait_for_a_holder_that_lets_go() {
    // A one-shot call holds the run's lock for a moment; a `daemon start` that meets it is not left waiting for a
    // socket nobody will bind: when the lock is free it serves itself.
    let g = game("dm_holder_goes");
    let run = new_run(&g);
    let id = fs::read_to_string(Path::new(&run).join("run.id"))
        .unwrap()
        .trim()
        .to_string();
    let lock = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(g.join("runs/locks").join(format!("{id}.lock")))
        .unwrap();
    use std::os::fd::AsRawFd;
    // SAFETY: valid descriptor.
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let _stop = StopOnDrop(run.clone());
    let starter = Command::new(BIN)
        .args(["daemon", "start", &run])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(600));
    drop(lock); // the holder is done
    let o = starter.wait_with_output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(
        String::from_utf8_lossy(&o.stdout).starts_with("daemon serving"),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    assert_eq!(act(&run, "wait 2").lines().next(), Some("tick 2"));
}

#[test]
fn a_failed_close_is_not_reported_as_run_closed() {
    // The adapter wedges and is killed; the store then refuses the `adapter_failed` close. The row is still open, so
    // the reply must be `failed`, never `run_closed`.
    let (g, _pidfile) = wedged_game("dm_close_refused");
    let run = new_run_cfg(&g, "[store]\nstep_deadline_secs = 3\n");
    start_env(&run, &[("PLAYTRACE_FAILPOINT", "close_failed_error")]);
    let s = sock(&run);
    let r = step(&s, 0, "hold right 30"); // wedges at tick 25
    assert_eq!(r["err"], "failed", "{r}");
    assert!(
        r["message"]
            .as_str()
            .unwrap()
            .contains("close_failed_error"),
        "{r}"
    );
    assert_eq!(run_row(&g), (0, false, None), "the row is still open");
}

#[test]
fn a_close_that_landed_is_reported_even_if_the_rebuild_after_it_failed() {
    let g = game("dm_close_rebuild");
    let run = new_run_cfg(&g, "");
    start_env(
        &run,
        &[("PLAYTRACE_FAILPOINT", "rebuild_error_after_close")],
    );
    let s = sock(&run);
    let r = raw(&s, json!({"op": "close", "reason": "closed_by_harness"})).unwrap();
    assert_eq!(
        (r["closed"].as_bool(), r["already"].as_bool()),
        (Some(true), Some(false)),
        "{r}"
    );
    assert_eq!(run_row(&g), (0, true, Some("closed_by_harness".into())));
    assert!(
        file(&run, "daemon.log").contains("could not be rebuilt"),
        "{}",
        file(&run, "daemon.log")
    );
}

#[test]
fn quit_on_a_closed_run_through_an_engineless_daemon_says_run_closed() {
    let g = game("dm_quit_closed");
    let run = new_run_cfg(&g, "");
    act(&run, "hold right 5");
    ok(&["close", &run, "--reason", "closed_by_harness"]);
    ok(&["daemon", "start", &run]);
    let _stop = StopOnDrop(run.clone());
    let o = pt(&["act", &run, "quit"]);
    assert!(!o.status.success());
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(e.contains("run_closed") || e.contains("closed"), "{e}");
    assert!(!e.contains("refused the call"), "{e}");
}

#[test]
fn a_start_appends_to_the_daemon_log() {
    let g = game("dm_log_append");
    let run = new_run_cfg(&g, "");
    fs::write(
        Path::new(&run).join("daemon.log"),
        "an earlier daemon's line\n",
    )
    .unwrap();
    let _stop = StopOnDrop(run.clone());
    ok(&["daemon", "start", &run, "--ready-secs", "60"]);
    let log = file(&run, "daemon.log");
    assert!(
        log.starts_with("an earlier daemon's line\n") && log.contains("serving"),
        "{log}"
    );
}

#[test]
fn a_forks_inherited_steps_are_not_its_last_result() {
    let g = game("dm_fork_last");
    let run = new_run_cfg(&g, "");
    act(&run, "hold right 6");
    act(&run, "hold right 4");
    let child = ok(&["fork", &run, "--at", "6"])
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let _stop = StopOnDrop(child.clone());
    ok(&["daemon", "start", &child]);
    let s = sock(&child);
    let h = raw(&s, json!({"op": "head"})).unwrap();
    assert_eq!(
        (h["head"].as_u64(), h["last"].is_null()),
        (Some(1), true),
        "{h}"
    );
    // The parent's step 1 is not answerable from the child: no saved receipt, an honest stale_sequence.
    let r = step(&s, 0, "hold right 6");
    assert_eq!(
        (r["err"].as_str(), r["head"].as_u64()),
        (Some("stale_sequence"), Some(1)),
        "{r}"
    );
    // A first step at the fork's head runs.
    let r = step(&s, 1, "hold right 3");
    assert_eq!(
        (r["ok"].as_str(), r["seq"].as_u64()),
        (Some("receipt"), Some(2)),
        "{r}"
    );
    let h = raw(&s, json!({"op": "head"})).unwrap();
    assert_eq!(h["last"]["seq"], 2, "{h}");
}

#[test]
fn an_action_over_the_tick_cap_is_a_usage_error_through_the_daemon() {
    let g = game("dm_cap");
    let run = new_run_cfg(&g, "");
    let _stop = StopOnDrop(run.clone());
    ok(&["daemon", "start", &run]);
    let s = sock(&run);
    let r = step(&s, 0, "wait 20000; wait 20000");
    assert_eq!(r["err"], "usage", "{r}");
    assert!(
        r["text"]
            .as_str()
            .unwrap()
            .contains("at most 36000 ticks (600 s) in one action"),
        "{r}"
    );
    assert_eq!((n_steps(&g), run_row(&g).0), (0, 0), "nothing ran");
    // a paced tap that can run past the cap is refused the same way
    let r = step(&s, 0, "tap jump --until coin --max 50 --wait-max 36000");
    assert_eq!(r["err"], "usage", "{r}");
    assert_eq!(
        step(&s, 0, "wait 20000; wait 16000")["seq"],
        1,
        "exactly at the cap runs"
    );
}

#[test]
fn a_wedged_quit_after_the_budget_step_leaves_the_receipt_and_a_log_line() {
    let g = game_with("dm_quit_wedge", &["--hang-quit-after", "1"]);
    let run = new_run_cfg(&g, "[store]\nstep_budget = 1\nstep_deadline_secs = 3\n");
    start_env(&run, &[]);
    let s = sock(&run);
    let daemon = daemon_pid(&s);
    let r = step(&s, 0, "hold right 4");
    assert_eq!(
        (
            r["ok"].as_str(),
            r["closed"].as_bool(),
            r["end_reason"].as_str()
        ),
        (Some("receipt"), Some(true), Some("step_budget")),
        "{r}"
    );
    wait_dead(daemon);
    assert!(
        file(&run, "daemon.log").contains("did not stop cleanly"),
        "{}",
        file(&run, "daemon.log")
    );
    assert_eq!(run_row(&g), (1, true, Some("step_budget".into())));
}

#[test]
fn a_replay_that_hangs_ends_the_starter_and_the_adapters_group() {
    let (g, pidfile) = wedged_game("dm_replay_hang");
    set_flags(&g, &[]); // the run is made on a game that does not hang
    let run = new_run_cfg(&g, "");
    act(&run, "hold right 30");
    set_flags(
        &g,
        &["--hang-at", "25", "--pid-file", pidfile.to_str().unwrap()],
    ); // replaying it now wedges at tick 25
    let t = Instant::now();
    let o = pt(&["daemon", "start", &run, "--ready-secs", "2"]);
    assert!(
        !o.status.success(),
        "the starter fails: {}",
        String::from_utf8_lossy(&o.stdout)
    );
    assert!(
        t.elapsed() < Duration::from_secs(30),
        "within the budget, not after the hang: {:?}",
        t.elapsed()
    );
    // The daemon's own timer ended it and took the adapter's group (the adapter's sleeping child too).
    let child: i32 = loop {
        if let Ok(t) = fs::read_to_string(format!("{}.child", pidfile.display())) {
            break t.trim().parse().unwrap();
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    wait_dead(child);
    let pid: i32 = fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    wait_dead(pid);
}

#[test]
fn a_fork_closed_before_it_played_answers_run_closed_with_no_last_result() {
    let g = game("dm_fork_closed");
    let run = new_run_cfg(&g, "");
    act(&run, "hold right 6");
    let child = ok(&["fork", &run, "--at", "6"])
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    ok(&["close", &child, "--reason", "closed_by_harness"]);
    let _stop = StopOnDrop(child.clone());
    ok(&["daemon", "start", &child]);
    let s = sock(&child);
    let r = step(&s, 1, "hold right 3");
    assert_eq!(
        (r["err"].as_str(), r["last"].is_null()),
        (Some("run_closed"), true),
        "{r}"
    );
    let h = raw(&s, json!({"op": "head"})).unwrap();
    assert_eq!(
        (h["closed"].as_bool(), h["last"].is_null()),
        (Some(true), true),
        "{h}"
    );
}

#[test]
fn a_fork_child_made_just_now_is_not_closed_as_an_orphan_whatever_its_header_says() {
    let g = game("dm_young_fork");
    let parent = new_run(&g);
    act(&parent, "hold right 6");
    let pid = fs::read_to_string(Path::new(&parent).join("run.id"))
        .unwrap()
        .trim()
        .to_string();
    // The parent's header (copied into every fork) and row are old.
    db(&g).execute("UPDATE runs SET header_json = json_set(header_json, '$.created', '2020-01-01T00:00:00Z'), created_at = '2020-01-01T00:00:00.000Z' WHERE id = ?1", [&pid]).unwrap();
    let child = ok(&["fork", &parent, "--at", "6"])
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let cid = fs::read_to_string(Path::new(&child).join("run.id"))
        .unwrap()
        .trim()
        .to_string();
    fs::remove_file(Path::new(&child).join("run.id")).unwrap(); // looks orphaned: the row exists, the sidecar does not
    let runs = g.join("runs");
    let out = ok(&[
        "workspace",
        "check",
        "--runs",
        runs.to_str().unwrap(),
        "--close-orphans",
    ]);
    assert!(
        out.contains(&format!("orphan {cid} ")) && out.contains("created less than 5 minutes ago"),
        "{out}"
    );
    assert!(
        !run_row_of(&g, &cid).0,
        "a row inserted just now is left open"
    );
    // An old row is closed, and a row whose time cannot be read is treated as young.
    db(&g)
        .execute(
            "UPDATE runs SET created_at = 'garbage' WHERE id = ?1",
            [&cid],
        )
        .unwrap();
    assert!(
        ok(&[
            "workspace",
            "check",
            "--runs",
            runs.to_str().unwrap(),
            "--close-orphans"
        ])
        .contains("created less than")
    );
    assert!(!run_row_of(&g, &cid).0);
    db(&g)
        .execute(
            "UPDATE runs SET created_at = '2020-01-01T00:00:00.000Z' WHERE id = ?1",
            [&cid],
        )
        .unwrap();
    assert!(
        ok(&[
            "workspace",
            "check",
            "--runs",
            runs.to_str().unwrap(),
            "--close-orphans"
        ])
        .contains("closed (closed_by_harness)")
    );
    assert!(run_row_of(&g, &cid).0);
}

#[test]
fn the_one_shot_path_does_not_call_an_open_run_adapter_failed() {
    // The adapter dies and the store refuses the close: the run row is still open, so the error is not `adapter_failed`
    // and the run is not reported closed.
    let g = game_with("dm_oneshot_close", &["--crash-at", "25"]);
    let run = new_run_cfg(&g, "");
    let o = pt_env(
        &["act", &run, "hold right 30"],
        &[("PLAYTRACE_FAILPOINT", "close_failed_error")],
    );
    assert!(!o.status.success());
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(!e.contains("adapter_failed"), "{e}");
    assert_eq!(run_row(&g), (0, false, None));
}
