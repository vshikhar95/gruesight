//! `playtrace mcp` end to end: an rmcp client in this process against the binary as a child server.

use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::RunningService;
use rmcp::{RoleClient, ServiceExt, transport::TokioChildProcess};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Std;

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");

fn game(name: &str) -> PathBuf {
    game_with(name, &[])
}

/// A game whose mock adapter takes `flags`.
fn game_with(name: &str, flags: &[&str]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    set_flags(&dir, flags);
    dir
}

fn set_flags(dir: &Path, flags: &[&str]) {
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
}

/// Stops the run's daemon when a test ends, even by a failed assertion (the connector starts it, nobody else would stop it).
struct Stop(String);
impl Stop {
    fn new(run: &str) -> Stop {
        Stop(run.to_string())
    }
}
impl Drop for Stop {
    fn drop(&mut self) {
        let _ = pt(&["daemon", "stop", &self.0]);
    }
}

/// Rows of `steps` in the run's workspace database.
fn n_steps(g: &Path) -> i64 {
    rusqlite::Connection::open(g.join("runs/playtrace.db"))
        .unwrap()
        .query_row("SELECT count(*) FROM steps", [], |r| r.get(0))
        .unwrap()
}

/// `(head_seq, closed, end_reason)` of the only run in the workspace.
fn run_row(g: &Path) -> (u64, bool, Option<String>) {
    rusqlite::Connection::open(g.join("runs/playtrace.db"))
        .unwrap()
        .query_row("SELECT head_seq, closed, end_reason FROM runs", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap()
}

fn pt(args: &[&str]) -> std::process::Output {
    pt_env(args, &[])
}

fn pt_env(args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
    Std::new(BIN)
        .args(args)
        .envs(env.iter().copied())
        .output()
        .unwrap()
}

/// A fresh run of a fresh game; returns (game, run).
fn new_run(name: &str) -> (PathBuf, String) {
    let g = game(name);
    let out = pt(&["new", g.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    (
        g,
        stdout
            .lines()
            .next()
            .unwrap()
            .strip_prefix("run ")
            .unwrap()
            .to_string(),
    )
}

async fn connect(
    run: &str,
    game: &Path,
    notebook: Option<&Path>,
) -> RunningService<RoleClient, ()> {
    connect_with(run, game, notebook, &[]).await
}

async fn connect_with(
    run: &str,
    game: &Path,
    notebook: Option<&Path>,
    extra: &[&str],
) -> RunningService<RoleClient, ()> {
    connect_env(run, game, notebook, extra, &[]).await
}

async fn call(c: &RunningService<RoleClient, ()>, tool: &str, args: Value) -> CallToolResult {
    let p = CallToolRequestParams::new(tool.to_string())
        .with_arguments(args.as_object().unwrap().clone());
    c.call_tool(p).await.unwrap()
}

fn text(r: &CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|b| b.as_text().map(|t| t.text.clone()))
        .collect()
}

fn envelope(r: &CallToolResult) -> Value {
    r.meta.as_ref().unwrap().0["playtrace/envelope"].clone()
}

fn inputs(run: &str) -> String {
    fs::read_to_string(Path::new(run).join("inputs.jsonl")).unwrap_or_default()
}

async fn connect_env(
    run: &str,
    game: &Path,
    notebook: Option<&Path>,
    extra: &[&str],
    env: &[(&str, &str)],
) -> RunningService<RoleClient, ()> {
    let mut c = tokio::process::Command::new(BIN);
    c.args(["mcp", "--run", run, "--game", game.to_str().unwrap()])
        .args(extra)
        .envs(env.iter().copied());
    if let Some(n) = notebook {
        c.args(["--notebook", n.to_str().unwrap()]);
    }
    ().serve(TokioChildProcess::new(c).unwrap()).await.unwrap()
}

fn is_err(r: &CallToolResult) -> bool {
    r.is_error == Some(true)
}

// ---------------------------------------------------------------- a raw stdio client (cancellations need exact bytes)

use std::io::{BufRead, BufReader, Write};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// `playtrace mcp` over plain stdio: the test decides which bytes go out in which write, and sees every message back.
struct Raw {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    rx: mpsc::Receiver<Value>,
    seen: Vec<Value>,
    next: u64,
    run: String,
}

impl Raw {
    fn start(run: &str, g: &Path, env: &[(&str, &str)]) -> Raw {
        let mut child = Std::new(BIN)
            .arg("mcp")
            .env("PLAYTRACE_ROLE", "player")
            .env("PLAYTRACE_RUN", run)
            .env("PLAYTRACE_GAME", g)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if let Ok(v) = serde_json::from_str::<Value>(&line)
                    && tx.send(v).is_err()
                {
                    return;
                }
            }
        });
        let mut r = Raw {
            child,
            stdin,
            rx,
            seen: vec![],
            next: 1,
            run: run.to_string(),
        };
        r.write(&[r#"{"jsonrpc":"2.0","id":"init","method":"initialize","params":{"protocolVersion":"2099-01-01","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#.to_string()]);
        assert!(
            r.wait(&json!("init"), Duration::from_secs(60)).is_some(),
            "initialize was not answered"
        );
        r.write(&[r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_string()]);
        r
    }

    /// All `lines` in ONE write, so the server's stdin delivers them together.
    fn write(&mut self, lines: &[String]) {
        let mut buf = lines.join("\n");
        buf.push('\n');
        self.stdin.write_all(buf.as_bytes()).unwrap();
        self.stdin.flush().unwrap();
    }

    fn call_line(&mut self, tool: &str, args: Value) -> (u64, String) {
        let id = self.next;
        self.next += 1;
        (id, json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": tool, "arguments": args}}).to_string())
    }

    fn cancel_line(id: u64) -> String {
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id, "reason": "test"}}).to_string()
    }

    fn call(&mut self, tool: &str, args: Value) -> u64 {
        let (id, line) = self.call_line(tool, args);
        self.write(&[line]);
        id
    }

    /// The message answering request `id`, or `None` after `within`.
    fn wait(&mut self, id: &Value, within: Duration) -> Option<Value> {
        let t = Instant::now();
        loop {
            if let Some(i) = self.seen.iter().position(|m| m["id"] == *id) {
                return Some(self.seen.remove(i));
            }
            let left = within.checked_sub(t.elapsed())?;
            match self.rx.recv_timeout(left) {
                Ok(m) => self.seen.push(m),
                Err(_) => return None,
            }
        }
    }

    /// `(is_error, text)` of a tool result.
    fn result(&mut self, id: u64) -> (bool, String) {
        let m = self
            .wait(&json!(id), Duration::from_secs(120))
            .unwrap_or_else(|| panic!("no answer to request {id}"));
        let r = &m["result"];
        assert!(r.is_object(), "{m}");
        let text: String = r["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["text"].as_str())
            .collect();
        if r["isError"] == true {
            assert_covered(&self.run, &text); // every error any test here provokes is in surface.json
        }
        (r["isError"] == true, text)
    }

    fn say(&mut self, tool: &str, args: Value) -> (bool, String) {
        let id = self.call(tool, args);
        self.result(id)
    }

    /// The message of the PROTOCOL error that answers a call (an unknown tool name is the only one a player can cause).
    fn protocol_error(&mut self, tool: &str, args: Value) -> String {
        let id = self.call(tool, args);
        let m = self
            .wait(&json!(id), Duration::from_secs(60))
            .unwrap_or_else(|| panic!("no answer to request {id}"));
        assert!(m["result"].is_null(), "expected a protocol error: {m}");
        m["error"]["message"]
            .as_str()
            .unwrap_or_else(|| panic!("{m}"))
            .to_string()
    }

    fn step(&mut self, action: &str) -> (bool, String) {
        self.say("step", json!({"action": action}))
    }

    /// Kills the server: no goodbye, like a crash or a SIGKILL.
    fn kill(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ---------------------------------------------------------------- the surface covers every player string

/// `{constant name: text}` of `surface.json`'s `player_text` field for the run (the first surface the connector wrote).
fn registry(run: &str) -> Vec<(String, String)> {
    let v: Value = serde_json::from_str(
        &fs::read_to_string(Path::new(run).join("cycle/surface.json"))
            .expect("the connector wrote surface.json before its first call ran"),
    )
    .unwrap();
    v["player_text"]["value"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, t)| (k.clone(), t.as_str().unwrap().to_string()))
        .collect()
}

/// Whether `s` is `template` with every `{slot}` filled by something.
fn fits(template: &str, s: &str) -> bool {
    let mut parts: Vec<&str> = vec![];
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        let slot = rest[i + 1..]
            .find('}')
            .map(|j| &rest[i + 1..i + 1 + j])
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
        match slot {
            Some(n) => {
                parts.push(&rest[..i]);
                rest = &rest[i + n.len() + 2..];
            }
            None => {
                parts.push(&rest[..=i]);
                rest = &rest[i + 1..];
            }
        }
    }
    parts.push(rest);
    // merge pieces that were not slots back into their literal neighbours is unnecessary: a literal brace piece is just a literal
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if parts.len() == 1 {
        return s == first;
    }
    if !s.starts_with(first)
        || !s[first.len()..].ends_with(last)
        || s.len() < first.len() + last.len()
    {
        return false;
    }
    let mut at = first.len();
    let end = s.len() - last.len();
    for lit in &parts[1..parts.len() - 1] {
        match s[at..end].find(lit) {
            Some(i) => at += i + lit.len(),
            None => return false,
        }
    }
    true
}

/// The player-visible words of an error result are all in the surface's `player_text`: the message, the "nothing ran" line and
/// the fix line (what follows them is a receipt, the game's own words). A new error string that is not in the table fails here.
fn assert_covered(run: &str, text: &str) {
    let reg = registry(run);
    let words: Vec<&str> = reg
        .iter()
        .filter(|(k, _)| !["ERROR_LINE", "FIX_LINE"].contains(&k.as_str()))
        .map(|(_, t)| t.as_str())
        .collect();
    let said = |m: &str| words.iter().any(|w| fits(w, m));
    let mut lines = text.lines();
    let first = lines.next().unwrap_or_default();
    let msg = first
        .strip_prefix("error[")
        .and_then(|r| r.split_once("]: "))
        .unwrap_or_else(|| panic!("an error result starts with error[code]: {text:?}"))
        .1;
    let below = reg
        .iter()
        .find(|(k, _)| k == "LAST_RESULT_BELOW")
        .unwrap()
        .1
        .as_str();
    let head = msg.strip_suffix(below).map_or(msg, str::trim_end);
    assert!(
        said(msg) || said(head),
        "player text not in surface.json: {msg:?}"
    );
    let Some(next) = lines.next() else { return };
    let is_ran = ["NOTHING_RAN", "NOTHING_WRITTEN", "RAN_OF", "RAN_RUN_CLOSED"]
        .iter()
        .any(|k| reg.iter().any(|(n, t)| n == k && fits(t, next)));
    if !is_ran {
        return; // a receipt follows
    }
    let fix = lines
        .next()
        .and_then(|l| l.strip_prefix("fix: "))
        .unwrap_or_else(|| panic!("a fix line follows {next:?}: {text:?}"));
    assert!(said(fix), "fix line not in surface.json: {fix:?}");
}

/// One entry of the surface's `player_text`, by its constant name.
fn tpl(run: &str, key: &str) -> String {
    registry(run)
        .into_iter()
        .find(|(k, _)| k == key)
        .unwrap_or_else(|| panic!("{key} is not in player_text"))
        .1
}

/// The table's rendering of entry `key` with `slots` filled.
fn say(run: &str, key: &str, slots: &[(&str, &str)]) -> String {
    slots
        .iter()
        .fold(tpl(run, key), |t, (k, v)| t.replace(&format!("{{{k}}}"), v))
}

/// The three lines of an error as the table renders them: `error[code]: msg`, `ran`, `fix: <entry fix_key>`.
fn three(run: &str, code: &str, msg: &str, ran: &str, fix_key: &str) -> String {
    format!(
        "{}\n{ran}\n{}",
        say(run, "ERROR_LINE", &[("code", code), ("msg", msg)]),
        say(run, "FIX_LINE", &[("fix", &tpl(run, fix_key))])
    )
}

const UNSEEN: &str = "error[unseen_result]: your previous step did run, and its result is below. Nothing new ran. Read it, then send your next action.\n";

// ---------------------------------------------------------------- tools, schemas, arguments

#[tokio::test]
async fn lists_tools_by_notebook() {
    let (g, run) = new_run("mcp_tools");
    let _stop = Stop::new(&run);
    let c = connect(&run, &g, None).await;
    let tools = c.list_all_tools().await.unwrap();
    assert_eq!(
        tools.iter().map(|t| t.name.as_ref()).collect::<Vec<_>>(),
        ["step", "look", "help"]
    );
    let info = c.peer_info().unwrap().instructions.clone().unwrap();
    assert_eq!(
        info,
        "You play one game run with `step`. The run is fixed for this session. If a result does not arrive, send the same step again: it will not run twice."
    );
    c.cancel().await.unwrap();

    let nb = g.join("nb.jsonl");
    let c = connect(&run, &g, Some(&nb)).await;
    let tools = c.list_all_tools().await.unwrap();
    assert_eq!(
        tools.iter().map(|t| t.name.as_ref()).collect::<Vec<_>>(),
        [
            "step",
            "look",
            "help",
            "save_note",
            "replace_note",
            "list_notes"
        ]
    );
    for t in &tools {
        assert_eq!(t.input_schema["type"], "object", "{}", t.name);
        assert_eq!(t.input_schema["additionalProperties"], false, "{}", t.name);
    }
    c.cancel().await.unwrap();
}

#[tokio::test]
async fn served_tools_match_spec() {
    let (g, run) = new_run("mcp_spec");
    let _stop = Stop::new(&run);
    let nb = g.join("nb.jsonl");
    let c = connect(&run, &g, Some(&nb)).await;
    let tools = c.list_all_tools().await.unwrap();
    let by = |n: &str| tools.iter().find(|t| t.name == n).unwrap();
    let schema = |n: &str| Value::Object((*by(n).input_schema).clone());
    assert_eq!(
        schema("step"),
        json!({"type": "object", "properties": {"action": {"type": "string", "description": "one input, or several separated by ';', e.g. `hold <button> 10`"}}, "required": ["action"], "additionalProperties": false})
    );
    for n in ["look", "help"] {
        assert_eq!(
            schema(n),
            json!({"type": "object", "properties": {}, "additionalProperties": false}),
            "{n}"
        );
    }
    let id = json!({"type": "string", "pattern": "^[0-9a-f]{8}$"});
    assert_eq!(
        schema("save_note"),
        json!({"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"], "additionalProperties": false})
    );
    assert_eq!(
        schema("replace_note"),
        json!({"type": "object", "properties": {"id": id, "text": {"type": "string"}}, "required": ["id", "text"], "additionalProperties": false})
    );
    assert_eq!(
        schema("list_notes"),
        json!({"type": "object", "properties": {}, "additionalProperties": false})
    );
    assert!(
        by("step")
            .description
            .as_deref()
            .unwrap()
            .starts_with("Send one action to the game and get what you see next.")
    );
    assert_eq!(
        by("look").description.as_deref(),
        Some("See the game as it is now. Changes nothing, so it is always safe to repeat.")
    );
    assert_eq!(
        by("help").description.as_deref(),
        Some("List the inputs and this game's buttons. Changes nothing.")
    );
    let info = c.peer_info().unwrap().instructions.clone().unwrap();
    assert!(!info.contains('/'), "no paths in instructions: {info}");
    c.cancel().await.unwrap();
}

#[tokio::test]
async fn step_and_look_match_the_cli_and_replay() {
    let (g, run) = new_run("mcp_step");
    let _stop = Stop::new(&run);
    let c = connect(&run, &g, None).await;
    let r = call(&c, "look", json!({})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let cli = pt(&["act", &run, "--game", g.to_str().unwrap(), "look"]);
    assert_eq!(text(&r).as_bytes(), &cli.stdout[..]);
    let e = envelope(&r);
    assert_eq!(
        (
            e["tool"].as_str(),
            e["ok"].as_bool(),
            e["tick_before"].as_u64(),
            e["tick_after"].as_u64()
        ),
        (Some("look"), Some(true), Some(0), Some(0))
    );
    assert!(e["error"].is_null() && r.structured_content.is_none());

    let r = call(&c, "step", json!({"action": "hold right 5"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let e = envelope(&r);
    assert_eq!(
        (
            e["tool"].as_str(),
            e["tick_before"].as_u64(),
            e["tick_after"].as_u64(),
            e["ran"].as_u64(),
            e["seq"].as_u64()
        ),
        (Some("step"), Some(0), Some(5), Some(1), Some(1))
    );
    assert!(
        text(&r).starts_with("tick 5\n") && !text(&r).contains("[tick"),
        "{}",
        text(&r)
    );
    c.cancel().await.unwrap();
    assert!(pt(&["daemon", "stop", &run]).status.success());
    assert!(pt(&["replay", &run]).status.success());
}

#[tokio::test]
async fn reads_make_no_step() {
    let (g, run) = new_run("mcp_reads");
    let _stop = Stop::new(&run);
    let c = connect(&run, &g, None).await;
    let r = call(&c, "step", json!({"action": "hold right 5"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let (steps, row, files) = (n_steps(&g), run_row(&g), inputs(&run));
    assert_eq!((steps, row.0), (1, 1));
    for _ in 0..2 {
        for tool in ["look", "help"] {
            let r = call(&c, tool, json!({})).await;
            assert!(!is_err(&r), "{tool}: {}", text(&r));
            assert_eq!(envelope(&r)["tool"], tool);
        }
    }
    assert!(text(&call(&c, "help", json!({})).await).contains("hold <button>... <ticks>"));
    assert_eq!(
        (n_steps(&g), run_row(&g), inputs(&run)),
        (steps, row, files),
        "look and help left the run alone"
    );
    // a read that is sent as a step is a usage error, and nothing runs either
    let r = call(&c, "step", json!({"action": "look"})).await;
    assert!(
        is_err(&r) && text(&r).starts_with("error[usage]"),
        "{}",
        text(&r)
    );
    assert_eq!(n_steps(&g), steps);
    // the next step goes on from the same head
    let r = call(&c, "step", json!({"action": "hold right 3"})).await;
    assert_eq!(envelope(&r)["seq"], 2, "{}", text(&r));
    c.cancel().await.unwrap();
}

#[tokio::test]
async fn refuses_paths_flags_and_bad_args() {
    let (g, run) = new_run("mcp_refuse");
    let _stop = Stop::new(&run);
    let c = connect(&run, &g, None).await;
    call(&c, "step", json!({"action": "hold right 2"})).await;
    let (before, steps) = (inputs(&run), n_steps(&g));
    for args in [
        json!({"action": "hold right 1", "run": "/tmp/x"}),
        json!({"action": "/other/run look"}),
        json!({"action": "-h"}),
        json!({"action": "--strict look"}),
        json!({}),
        json!({"action": 5}),
        json!({"action": "jmup"}),
    ] {
        let r = call(&c, "step", args.clone()).await;
        assert!(is_err(&r), "{args}: {}", text(&r));
        assert_eq!(inputs(&run), before, "{args} recorded something");
    }
    assert_eq!(n_steps(&g), steps);
    let r = call(&c, "step", json!({"action": "jmup"})).await;
    assert!(
        text(&r).starts_with("error[unknown_command]: unknown command \"jmup\""),
        "{}",
        text(&r)
    );
    assert!(
        text(&r).contains("nothing ran; tick 2\nfix: "),
        "{}",
        text(&r)
    );
    assert_eq!(envelope(&r)["error"]["code"], "unknown_command");
    assert!(is_err(&call(&c, "look", json!({"action": "x"})).await));
    assert!(
        c.call_tool(CallToolRequestParams::new("nope".to_string()))
            .await
            .is_err(),
        "unknown tool is a protocol error"
    );
    assert!(
        c.call_tool(CallToolRequestParams::new("act".to_string()))
            .await
            .is_err(),
        "`act` is gone"
    );
    c.cancel().await.unwrap();
}

#[tokio::test]
async fn notes_round_trip() {
    let (g, run) = new_run("mcp_notes");
    let _stop = Stop::new(&run);
    let nb = g.join("nb.jsonl");
    let c = connect(&run, &g, Some(&nb)).await;
    let r = call(&c, "save_note", json!({"retract": true})).await;
    assert_eq!(r.is_error, Some(true));
    let id = |r: &CallToolResult| text(r).split(' ').nth(1).unwrap().to_string(); // "noted <id> <text>"
    let r = call(&c, "save_note", json!({"text": "pit at x 12"})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let first = id(&r);
    let r = call(&c, "list_notes", json!({})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert!(text(&r).contains("pit at x 12"), "{}", text(&r));
    // replace it: `list_notes` shows the new text only
    let r = call(
        &c,
        "replace_note",
        json!({"id": first, "text": "pit at x 14"}),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert_eq!(envelope(&r)["tool"], "replace_note");
    let list = text(&call(&c, "list_notes", json!({})).await);
    assert!(
        list.contains("pit at x 14") && !list.contains("pit at x 12"),
        "{list}"
    );
    c.cancel().await.unwrap();
}

/// The CLI's stderr under the player role, from its `error[` line on.
fn cli_error(run: &str, game: &Path, cmd: &[&str]) -> String {
    let mut c = Std::new(BIN);
    c.args(["act", run, "--game", game.to_str().unwrap(), "--"])
        .args(cmd)
        .env("PLAYTRACE_ROLE", "player")
        .env("PLAYTRACE_TRANSPORT", "mcp");
    let e = String::from_utf8(c.output().unwrap().stderr).unwrap();
    e[e.find("error[").unwrap()..].trim_end().to_string()
}

#[tokio::test]
async fn usage_errors_read_as_the_cli_role_stderr() {
    let (g, run) = new_run("mcp_errors");
    let _stop = Stop::new(&run);
    let c = connect(&run, &g, None).await;
    call(&c, "step", json!({"action": "hold right 2"})).await;
    for (cmd, code) in [
        ("jmup", "unknown_command"),
        ("hold jmup 2", "unknown_button"),
        ("wait-until nokind", "unknown_kind"),
        ("wait 1; hold jmup 1", "batch"),
        ("wait 100000000000000000000000000000", "usage"),
        ("wait 0", "usage"),
    ] {
        let r = call(&c, "step", json!({"action": cmd})).await;
        let words: Vec<&str> = cmd.split_whitespace().collect();
        assert!(is_err(&r));
        assert_eq!(text(&r), cli_error(&run, &g, &words), "{cmd}");
        let e = envelope(&r);
        assert_eq!(
            (
                e["error"]["code"].as_str(),
                e["ran"].as_u64(),
                e["tick_before"].as_u64(),
                e["tick_after"].as_u64()
            ),
            (Some(code), Some(0), Some(2), Some(2)),
            "{cmd}: {e}"
        );
    }
    c.cancel().await.unwrap();
}

#[tokio::test]
async fn concurrent_call_is_step_busy() {
    let g = game_with("mcp_busy", &["--step-delay-ms", "1500"]);
    let out = pt(&["new", g.to_str().unwrap()]);
    let run = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let _stop = Stop::new(&run);
    let c = connect(&run, &g, None).await;
    call(&c, "look", json!({})).await; // the daemon is up before the race
    let cmd = json!({"action": "hold right 6"});
    // the step goes first and runs 1.5 s; the others arrive while it does
    let later = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        tokio::join!(call(&c, "step", cmd.clone()), call(&c, "look", json!({})))
    };
    let (first, (second, third)) = tokio::join!(call(&c, "step", cmd.clone()), later);
    assert!(!is_err(&first), "{}", text(&first));
    let rs = [second, third];
    let busy: Vec<_> = rs.iter().filter(|r| is_err(r)).collect();
    assert_eq!(
        busy.len(),
        2,
        "{:?}",
        rs.iter().map(text).collect::<Vec<_>>()
    );
    let t = text(busy[0]);
    assert_eq!(
        t,
        "error[step_busy]: another call is still running. Nothing ran. Wait for its result, then send your next call.",
        "{t}"
    );
    assert_eq!(envelope(busy[0])["error"]["code"], "step_busy");
    assert_eq!(
        n_steps(&g),
        1,
        "exactly one step ran: the busy call did not kill the real one"
    );
    c.cancel().await.unwrap();
}

// ---------------------------------------------------------------- the step contract

/// A game with a slow adapter: one step takes about `ms`.
fn slow_run(name: &str, ms: &str) -> (PathBuf, String) {
    let g = game_with(name, &["--step-delay-ms", ms]);
    let out = pt(&["new", g.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    (
        g,
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .strip_prefix("run ")
            .unwrap()
            .to_string(),
    )
}

#[test]
fn a_step_keeps_the_clients_id_of_its_call_out_of_every_file() {
    let (g, run) = new_run("mcp_tool_use_id");
    let _stop = Stop::new(&run);
    let mut s = Raw::start(&run, &g, &[]);
    s.write(&[json!({"jsonrpc": "2.0", "id": 77, "method": "tools/call", "params": {"name": "step", "arguments": {"action": "hold right 6"}, "_meta": {"claudecode/toolUseId": "toolu_test_1"}}}).to_string()]);
    assert!(!s.result(77).0);
    assert!(!s.step("hold right 4").0);
    let c = rusqlite::Connection::open(g.join("runs/playtrace.db")).unwrap();
    let ids: Vec<Option<String>> = c
        .prepare("SELECT json_extract(invocation_json, '$.tool_use_id') FROM steps ORDER BY seq")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(ids, [Some("toolu_test_1".to_string()), None]);
    let found = Std::new("grep")
        .args(["-rl", "toolu_test_1", &run])
        .output()
        .unwrap();
    assert!(
        found.stdout.is_empty(),
        "the run's files (and so its sha) do not depend on it: {}",
        String::from_utf8_lossy(&found.stdout)
    );
}

#[test]
fn cancelled_then_same_action_applies_once() {
    let (g, run) = new_run("mcp_cancel_same");
    let _stop = Stop::new(&run);
    let mut s = Raw::start(&run, &g, &[]);
    let id = s.call("step", json!({"action": "hold right 6"}));
    let first = s.result(id);
    assert!(!first.0 && first.1.starts_with("tick 6\n"), "{first:?}");
    // the client says it gave up on that call (its reply may be lost): the same action comes back as the saved result
    s.write(&[Raw::cancel_line(id)]);
    let again = s.step("hold   right 6");
    assert_eq!(again, first, "the same result, not a second step");
    assert_eq!(n_steps(&g), 1);
    // and the next, different action runs from there
    let (err, t) = s.step("hold right 4");
    assert!(!err && t.starts_with("tick 10\n"), "{t}");
    assert_eq!(n_steps(&g), 2);
}

#[test]
fn cancelled_then_other_action_gets_unseen_result() {
    let (g, run) = new_run("mcp_cancel_other");
    let _stop = Stop::new(&run);
    let mut s = Raw::start(&run, &g, &[]);
    let id = s.call("step", json!({"action": "hold right 6"}));
    let first = s.result(id);
    s.write(&[Raw::cancel_line(id)]);
    let (err, t) = s.step("hold left 3");
    assert!(err, "{t}");
    assert_eq!(
        t,
        format!("{UNSEEN}{}", first.1),
        "the refusal, then the result the player may have missed"
    );
    assert_eq!(n_steps(&g), 1, "nothing new ran");
    // the refusal was read: now the other action runs
    let (err, t) = s.step("hold left 3");
    assert!(!err && t.starts_with("tick 9\n"), "{t}");
    assert_eq!(n_steps(&g), 2);
}

#[test]
fn late_cancel_marks_unseen() {
    let (g, run) = new_run("mcp_late_cancel");
    let _stop = Stop::new(&run);
    let mut s = Raw::start(&run, &g, &[]);
    let id = s.call("step", json!({"action": "hold right 6"}));
    let first = s.result(id); // the handler has returned and its reply is on the wire
    s.write(&[Raw::cancel_line(id)]); // rmcp dispatches a cancel for an answered request to `on_cancelled` all the same
    let (err, t) = s.step("hold left 3");
    assert!(err && t.starts_with(UNSEEN) && t.ends_with(&first.1), "{t}");
    assert_eq!(n_steps(&g), 1);
    // a cancel for a request that is not the pending one changes nothing
    let id2 = s.call("step", json!({"action": "hold left 3"}));
    let second = s.result(id2);
    assert!(!second.0, "{second:?}");
    s.write(&[Raw::cancel_line(id)]);
    let (err, t) = s.step("hold left 1");
    assert!(
        !err,
        "an old cancel does not mark the newer result unseen: {t}"
    );
    assert_eq!(n_steps(&g), 3);
}

#[test]
fn cancel_mid_step_marks_unseen() {
    let (g, run) = slow_run("mcp_cancel_mid", "3000");
    let _stop = Stop::new(&run);
    let mut s = Raw::start(&run, &g, &[]);
    s.say("look", json!({})); // the daemon is up
    let id = s.call("step", json!({"action": "hold right 6"}));
    // The step takes 3 s and the cancellation goes out 1 s after the call: the daemon has started the step by then (it needs a few
    // milliseconds), and the step cannot have ended.
    std::thread::sleep(Duration::from_millis(1000));
    s.write(&[Raw::cancel_line(id)]);
    // the call is still in flight: another call is refused until it ends, and nothing new runs meanwhile
    let t = Instant::now();
    let (err, text) = loop {
        let (err, text) = s.step("hold left 3");
        if !text.starts_with("error[step_busy]") {
            break (err, text);
        }
        assert!(
            t.elapsed() < Duration::from_secs(60),
            "the step never ended"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(err && text.starts_with(UNSEEN), "{text}");
    assert!(
        text.contains("tick 6\n"),
        "the result of the step that was cancelled: {text}"
    );
    assert_eq!(
        n_steps(&g),
        1,
        "the cancelled step ran once; the other action did not run"
    );
    assert!(
        s.wait(&json!(id), Duration::from_millis(300)).is_none(),
        "the reply to a cancelled request is dropped"
    );
}

#[test]
fn cancel_then_next_call_is_ordered() {
    let (g, run) = new_run("mcp_cancel_order");
    let _stop = Stop::new(&run);
    let mut s = Raw::start(&run, &g, &[]);
    let mut steps = 0;
    for i in 0..25u64 {
        let id = s.call(
            "step",
            json!({"action": format!("hold right {}", i % 5 + 1)}),
        );
        let first = s.result(id);
        assert!(!first.0, "{first:?}");
        steps += 1;
        // the cancel and the next call, written together in ONE write: the call must find the flag already set
        let (next, line) = s.call_line("step", json!({"action": "hold left 1"}));
        s.write(&[Raw::cancel_line(id), line]);
        let (err, t) = s.result(next);
        assert!(
            err && t.starts_with(UNSEEN) && t.ends_with(&first.1),
            "round {i}: the call ran ahead of the cancellation: {t}"
        );
        assert_eq!(n_steps(&g), steps, "round {i}: nothing new ran");
        // the refusal was read: the other action now runs, and the next round starts from a seen result
        assert!(!s.step("hold left 1").0);
        steps += 1;
    }
}

#[test]
fn new_connector_shows_last_result() {
    let (g, run) = new_run("mcp_new_connector");
    let _stop = Stop::new(&run);
    let mut s = Raw::start(&run, &g, &[]);
    let first = s.step("hold right 6");
    assert!(!first.0);
    s.kill();
    let mut s = Raw::start(&run, &g, &[]);
    let (err, t) = s.step("hold left 3");
    assert!(err && t == format!("{UNSEEN}{}", first.1), "{t}");
    assert_eq!(n_steps(&g), 1, "nothing new ran");
    assert!(!s.step("hold left 3").0);
    assert_eq!(n_steps(&g), 2);
}

#[test]
fn restart_then_same_action_applies_once() {
    let (g, run) = new_run("mcp_restart_same");
    let _stop = Stop::new(&run);
    let mut s = Raw::start(&run, &g, &[]);
    let first = s.step("hold right 6");
    assert!(!first.0);
    s.kill(); // after the commit, before the player could have acted on it
    let mut s = Raw::start(&run, &g, &[]);
    assert_eq!(
        s.step("hold right 6"),
        first,
        "the same action gets the saved result"
    );
    assert_eq!(n_steps(&g), 1);
    // and the new connector's pending result is now seen: the same action again is a new step
    assert_eq!(s.step("hold right 6").1.lines().next(), Some("tick 12"));
    assert_eq!(n_steps(&g), 2);
}

#[test]
fn look_after_missed_step_shows_it() {
    let (g, run) = new_run("mcp_look_missed");
    let _stop = Stop::new(&run);
    let mut s = Raw::start(&run, &g, &[]);
    let id = s.call("step", json!({"action": "hold right 6"}));
    let first = s.result(id);
    s.write(&[Raw::cancel_line(id)]);
    let (err, t) = s.say("look", json!({}));
    assert!(!err, "{t}");
    assert!(t.starts_with(&first.1), "the missed result first: {t}");
    let view = s.say("look", json!({})).1;
    assert!(
        t.ends_with(&view) && t.len() > first.1.len() + view.len(),
        "then the current view: {t}"
    );
    assert_eq!(
        (n_steps(&g), run_row(&g).0),
        (1, 1),
        "looks leave the head where it was"
    );
    // that look showed it: a different action now runs
    assert!(!s.step("hold left 2").0);
    assert_eq!(n_steps(&g), 2);
}

#[test]
fn run_changed_resyncs_head() {
    let (g, run) = new_run("mcp_run_changed");
    let _stop = Stop::new(&run);
    let mut s = Raw::start(&run, &g, &[]);
    assert!(!s.step("hold right 6").0);
    // another session steps the run (the CLI goes through the same daemon)
    assert!(
        pt(&["act", &run, "--game", g.to_str().unwrap(), "hold right 4"])
            .status
            .success()
    );
    let (err, t) = s.step("hold left 2");
    assert!(err && t.starts_with("error[run_changed]: "), "{t}");
    assert_eq!(n_steps(&g), 2, "the refused step did not run");
    // the connector now holds the store's last result as unseen: look shows it, then the view
    let (err, t) = s.say("look", json!({}));
    assert!(!err && t.starts_with("tick 10\n"), "{t}");
    // and the next step goes on from the store's head
    let (err, t) = s.step("hold left 2");
    assert!(!err && t.starts_with("tick 12\n"), "{t}");
    assert_eq!(n_steps(&g), 3);
    assert_eq!(run_row(&g).0, 3);
}

#[test]
fn look_leaves_the_connectors_head_alone() {
    let (g, run) = new_run("mcp_look_head");
    let _stop = Stop::new(&run);
    let mut s = Raw::start(&run, &g, &[]);
    assert!(!s.step("hold right 6").0);
    assert!(
        pt(&["act", &run, "--game", g.to_str().unwrap(), "hold right 4"])
            .status
            .success()
    ); // another session: head 2
    let (err, t) = s.say("look", json!({}));
    assert!(
        !err && t.contains("You stand"),
        "a look shows the game as it is now: {t}"
    );
    // had the look taken the store's head, this step would run from it; it must answer run_changed instead, and not run
    let (err, t) = s.step("hold left 2");
    assert!(err && t.starts_with("error[run_changed]: "), "{t}");
    assert_eq!((n_steps(&g), run_row(&g).0), (2, 2));
}

#[test]
fn adapter_failure_reads_as_run_failed() {
    let g = game_with("mcp_adapter_failed", &["--crash-at", "20"]);
    let out = pt(&["new", g.to_str().unwrap()]);
    let run = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let _stop = Stop::new(&run);
    let mut s = Raw::start(&run, &g, &[]);
    let first = s.step("hold right 5");
    assert!(!first.0);
    let (err, t) = s.step("hold right 30"); // the adapter dies at tick 20
    assert!(err && t.starts_with("error[run_failed]: "), "{t}");
    assert!(
        t.ends_with(&format!("{}closed\n", first.1)),
        "with the last result the player had, now closed: {t}"
    );
    assert!(!t.contains("run_closed"));
    assert_eq!(run_row(&g), (1, true, Some("adapter_failed".into())));
    assert!(Path::new(&run).join("cycle/adapter-error.txt").exists());
    // later calls on the dead run say the same
    let (err, t) = s.step("hold right 1");
    assert!(err && t.starts_with("error[run_failed]: "), "{t}");
    let (err, t) = s.say("look", json!({}));
    assert!(err && t.starts_with("error[run_failed]: "), "{t}");
    assert_eq!(n_steps(&g), 1);
}

#[test]
fn a_closed_run_reads_as_run_closed_and_the_budget_step_says_closed() {
    let g = game("mcp_budget");
    let cfg = g.join("run.toml");
    fs::write(&cfg, "[store]\nstep_budget = 2\n").unwrap();
    let out = pt(&[
        "new",
        g.to_str().unwrap(),
        "--config",
        cfg.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let _stop = Stop::new(&run);
    let mut s = Raw::start(&run, &g, &[]);
    assert!(!s.step("hold right 3").0);
    let last = s.step("hold right 3");
    assert!(
        !last.0 && last.1.starts_with("tick 6\n") && last.1.ends_with("closed\n"),
        "{last:?}"
    );
    let (err, t) = s.step("hold right 1");
    assert!(
        err && t.starts_with("error[run_closed]: ") && t.ends_with(&last.1),
        "{t}"
    );
    assert_eq!(run_row(&g), (2, true, Some("step_budget".into())));
    // the player resends the budget step after a missed reply: the saved result, closed word included
    let id = s.call("step", json!({"action": "hold right 3"}));
    let _ = s.result(id);
    s.kill();
    let mut s = Raw::start(&run, &g, &[]);
    assert_eq!(s.step("hold right 3"), last);
    assert_eq!(n_steps(&g), 2);
}

// ---------------------------------------------------------------- lost replies and a daemon that is gone

/// A socket between the connector and the daemon that relays every request, and drops the reply to the first `step` after the
/// daemon has answered it (so the step is committed and the connector sees a broken socket).
fn lossy_proxy(real: PathBuf, listen: PathBuf) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::atomic::Ordering;
    let steps = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = steps.clone();
    let l = UnixListener::bind(&listen).unwrap();
    std::thread::spawn(move || {
        for conn in l.incoming().map_while(Result::ok) {
            let mut line = String::new();
            if BufReader::new(&conn).read_line(&mut line).unwrap_or(0) == 0 {
                continue;
            }
            let Ok(mut up) = UnixStream::connect(&real) else {
                continue;
            };
            up.write_all(line.as_bytes()).unwrap();
            let mut reply = String::new();
            BufReader::new(&up).read_line(&mut reply).unwrap();
            if line.contains("\"op\":\"step\"") && seen.fetch_add(1, Ordering::SeqCst) == 0 {
                continue; // the reply is lost: the connection closes with nothing on it
            }
            let mut conn = conn;
            let _ = conn.write_all(reply.as_bytes());
        }
    });
    steps
}

#[test]
fn lost_reply_applies_once() {
    let (g, run) = new_run("mcp_lost_reply");
    // The daemon's socket is moved aside (a bound socket stays reachable under its new name) and the proxy listens where the connector looks.
    let o = Std::new(BIN)
        .args(["daemon", "start", &run])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    struct StopAt(String);
    impl Drop for StopAt {
        fn drop(&mut self) {
            let _ = Std::new(BIN).args(["daemon", "stop", &self.0]).output();
        }
    }
    let _stop = StopAt(run.clone());
    let o = Std::new(BIN)
        .args(["daemon", "socket", &run, "--game", g.to_str().unwrap()])
        .output()
        .unwrap();
    let listen = PathBuf::from(String::from_utf8(o.stdout).unwrap().trim());
    // Beside the original, so the rename never crosses a mount, and short enough for a socket path.
    let real = listen.with_file_name(format!("pt{}", std::process::id()));
    fs::rename(&listen, &real).unwrap();
    let step_requests = lossy_proxy(real, listen);
    let mut s = Raw::start(&run, &g, &[]);
    let (err, t) = s.step("hold right 6");
    assert!(
        !err && t.starts_with("tick 6\n"),
        "the resend was answered from the store: {t}"
    );
    assert_eq!(
        step_requests.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "the daemon was asked twice"
    );
    assert_eq!(n_steps(&g), 1, "and applied the action once");
    assert_eq!(run_row(&g).0, 1);
}

#[test]
fn lost_reply_with_the_daemon_gone_applies_once() {
    let (g, run) = new_run("mcp_lost_daemon");
    let _stop = Stop::new(&run);
    // the daemon commits the step and dies before it can reply
    let o = Std::new(BIN)
        .args(["daemon", "start", &run])
        .env("PLAYTRACE_FAILPOINT", "abort_after_commit")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let mut s = Raw::start(&run, &g, &[]);
    let (err, t) = s.step("hold right 6");
    assert!(
        !err && t.starts_with("tick 6\n"),
        "the connector started a daemon and sent the same request: {t}"
    );
    assert_eq!(n_steps(&g), 1);
    assert!(!s.step("hold right 4").0);
    assert_eq!(n_steps(&g), 2);
}

#[test]
fn daemon_unreachable_loses_nothing() {
    let (g, run) = new_run("mcp_unreachable");
    let _stop = Stop::new(&run);
    let mut s = Raw::start(&run, &g, &[]);
    let first = s.step("hold right 6");
    assert!(!first.0);
    // no daemon, and none can start: the adapter is gone
    assert!(pt(&["daemon", "stop", &run]).status.success());
    fs::write(
        g.join("playtrace.toml"),
        "adapter = [\"/nonexistent/adapter\"]\n",
    )
    .unwrap();
    let (err, t) = s.step("hold right 4");
    assert!(
        err && t
            == "error[daemon_unreachable]: the game server did not answer. Nothing was lost: send the same step again.",
        "{t}"
    );
    assert_eq!(n_steps(&g), 1);
    // the operator fixes it; the same step goes through and runs once
    set_flags(&g, &[]);
    let (err, t) = s.step("hold right 4");
    assert!(!err && t.starts_with("tick 10\n"), "{t}");
    assert_eq!(n_steps(&g), 2);
}

#[tokio::test]
async fn no_tool_text_holds_a_path() {
    const MARK: &str = "ZZMARKERZZ";
    let (g, run) = new_run(&format!("mcp_{MARK}"));
    let _stop = Stop::new(&run);
    let nb = g.join(format!("nb-{MARK}.jsonl"));
    let c = connect(&run, &g, Some(&nb)).await;
    let mut all = vec![];
    for (tool, args) in [
        ("step", json!({"action": "hold right 4"})),
        ("help", json!({})),
        ("step", json!({"action": "jmup"})),
        ("save_note", json!({"text": "pit at 12"})),
        ("replace_note", json!({"id": "deadbeef", "text": "x"})),
        ("save_note", json!({"text": "  "})),
        ("list_notes", json!({})),
        ("look", json!({})),
    ] {
        all.push(text(&call(&c, tool, args).await));
    }
    assert!(
        pt(&["act", &run, "--game", g.to_str().unwrap(), "quit"])
            .status
            .success()
    );
    all.push(text(
        &call(&c, "step", json!({"action": "hold right 1"})).await,
    ));
    let tools = c.list_all_tools().await.unwrap();
    all.extend(
        tools
            .iter()
            .map(|t| format!("{} {:?}", t.name, t.description)),
    );
    for t in &all {
        assert!(!t.contains(MARK), "{t}");
    }
    assert!(all[1].contains("use the `save_note` tool"), "{}", all[1]);
    assert!(
        all[4].starts_with("error[no_such_note]: ") && all[5].starts_with("error[note_empty]: "),
        "{} / {}",
        all[4],
        all[5]
    );
    assert!(all[8].starts_with("error[run_closed]: "), "{}", all[8]);
    c.cancel().await.unwrap();
}

#[tokio::test]
async fn reflect_role_has_only_note_tools() {
    let (g, run) = new_run("mcp_reflect");
    let nb = g.join("nb.jsonl");
    // memory-write off does not hide note from reflect
    let c = connect_with(
        &run,
        &g,
        Some(&nb),
        &["--role", "reflect", "--memory-write", "off"],
    )
    .await;
    let tools = c.list_all_tools().await.unwrap();
    assert_eq!(
        tools.iter().map(|t| t.name.as_ref()).collect::<Vec<_>>(),
        ["save_note", "replace_note", "list_notes"]
    );
    for t in ["step", "look", "help", "act"] {
        let p = CallToolRequestParams::new(t.to_string())
            .with_arguments(json!({"action": "look"}).as_object().unwrap().clone());
        assert!(c.call_tool(p).await.is_err(), "{t} must be an unknown tool");
    }
    assert_eq!(inputs(&run), "");
    assert_eq!(n_steps(&g), 0);
    c.cancel().await.unwrap();

    let out = Std::new(BIN)
        .args([
            "mcp",
            "--role",
            "reflect",
            "--run",
            &run,
            "--game",
            g.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("reflect needs a notebook"));
}

#[tokio::test]
async fn binding_comes_from_env_and_flags_win() {
    let (g, run) = new_run("mcp_env");
    let _stop = Stop::new(&run);
    let nb = g.join("nb.jsonl");
    let mut c = tokio::process::Command::new(BIN);
    c.arg("mcp")
        .env("PLAYTRACE_RUN", &run)
        .env("PLAYTRACE_GAME", &g)
        .env("PLAYTRACE_NOTEBOOK", &nb)
        .env("PLAYTRACE_ROLE", "reflect");
    let s = ().serve(TokioChildProcess::new(c).unwrap()).await.unwrap();
    let tools = s.list_all_tools().await.unwrap();
    assert_eq!(
        tools.iter().map(|t| t.name.as_ref()).collect::<Vec<_>>(),
        ["save_note", "replace_note", "list_notes"]
    );
    s.cancel().await.unwrap();

    let mut c = tokio::process::Command::new(BIN);
    // launchers export booleans as 1 (relay style); clap's default bool parser accepts only true/false
    c.args(["mcp", "--role", "player"])
        .env("PLAYTRACE_RUN", &run)
        .env("PLAYTRACE_GAME", &g)
        .env("PLAYTRACE_ROLE", "reflect");
    c.env("PLAYTRACE_EXPERIENCE_SINCE_FORK", "1")
        .env("PLAYTRACE_STRICT", "0");
    let s = ().serve(TokioChildProcess::new(c).unwrap()).await.unwrap();
    let tools = s.list_all_tools().await.unwrap();
    assert_eq!(
        tools.iter().map(|t| t.name.as_ref()).collect::<Vec<_>>(),
        ["step", "look", "help"]
    );
    s.cancel().await.unwrap();

    let help = Std::new(BIN)
        .args(["mcp", "--help"])
        .env("PLAYTRACE_RUN", "/secret/run")
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&help.stdout).contains("/secret/run"));
}

/// The client's tool timeout comes from one function: `mcp timeouts` prints it, and it nests around the run's own deadlines.
#[test]
fn mcp_timeouts_follow_the_run_config() {
    let (_g, run) = new_run("mcp_timeouts");
    let o = pt(&["mcp-timeouts", &run, "--json"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(
        (
            v["step_deadline_secs"].as_u64(),
            v["rebuild_secs"].as_u64(),
            v["connector_wait_secs"].as_u64(),
            v["client_tool_timeout_ms"].as_u64()
        ),
        (Some(300), Some(600), Some(960), Some(1_020_000))
    );
    assert_eq!(
        String::from_utf8(pt(&["mcp-timeouts", &run]).stdout)
            .unwrap()
            .trim(),
        "1020000"
    );

    let g = game("mcp_timeouts_cfg");
    let cfg = g.join("run.toml");
    fs::write(
        &cfg,
        "[store]\nstep_deadline_secs = 30\nrebuild_secs = 20\n",
    )
    .unwrap();
    let out = pt(&[
        "new",
        g.to_str().unwrap(),
        "--config",
        cfg.to_str().unwrap(),
    ]);
    let run = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let v: Value = serde_json::from_slice(&pt(&["mcp-timeouts", &run, "--json"]).stdout).unwrap();
    let (d, r, w, c) = (
        v["step_deadline_secs"].as_u64().unwrap(),
        v["rebuild_secs"].as_u64().unwrap(),
        v["connector_wait_secs"].as_u64().unwrap(),
        v["client_tool_timeout_ms"].as_u64().unwrap(),
    );
    assert_eq!((d, r), (30, 20));
    assert!(d + r < w && w * 1000 < c, "{v}");
}

/// Claude Code 2.x opens with a `server/discover` probe (protocol 2026-07-28) and rmcp-style clients may name a future
/// version in `initialize`; the server must answer both, and take PLAYTRACE_EXPERIENCE_SINCE_FORK=1 from the environment
/// (an unparsed "1" once made `mcp` exit before any handshake, which Claude reported as a pre-init hard close).
#[test]
fn answers_discover_and_future_initialize_with_env_binding() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let (g, run) = new_run("mcp_raw_handshake");
    let meta = r#""_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"t","version":"1"},"io.modelcontextprotocol/clientCapabilities":{}}"#;
    let msgs = [
        format!(r#"{{"jsonrpc":"2.0","id":"p","method":"server/discover","params":{{{meta}}}}}"#),
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2099-01-01","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#.to_string(),
    ];
    let mut child = Std::new(BIN)
        .arg("mcp")
        .env("PLAYTRACE_ROLE", "player")
        .env("PLAYTRACE_RUN", &run)
        .env("PLAYTRACE_GAME", &g)
        .env("PLAYTRACE_EXPERIENCE_SINCE_FORK", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    for m in &msgs {
        writeln!(stdin, "{m}").unwrap();
        let mut line = String::new();
        assert!(
            out.read_line(&mut line).unwrap() > 0,
            "server closed before answering {m}"
        );
        let v: Value = serde_json::from_str(&line).unwrap();
        assert!(v["result"].is_object(), "no result for {m}: {line}");
    }
    drop(stdin);
    let _ = child.wait();
}

/// Claude Code 2.1.x speaks the stateless lifecycle: `server/discover`, then requests with inline `_meta`, never `initialize`.
/// The first tool call must not wait for `initialized`, and surface.json is written lazily before it runs.
#[test]
fn stateless_lifecycle_tool_call_does_not_hang() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let (g, run) = new_run("mcp_stateless");
    let _stop = Stop::new(&run);
    let meta = r#""_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"claude-code","version":"2.1.330"},"io.modelcontextprotocol/clientCapabilities":{}}"#;
    let msgs = [
        format!(r#"{{"jsonrpc":"2.0","id":"p","method":"server/discover","params":{{{meta}}}}}"#),
        format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"look","arguments":{{}},{meta}}}}}"#
        ),
    ];
    let mut child = Std::new(BIN)
        .arg("mcp")
        .env("PLAYTRACE_ROLE", "player")
        .env("PLAYTRACE_RUN", &run)
        .env("PLAYTRACE_GAME", &g)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for m in &msgs {
            writeln!(stdin, "{m}").unwrap();
            let mut line = String::new();
            let n = out.read_line(&mut line).unwrap();
            if tx.send((n, line)).is_err() {
                return;
            }
        }
    });
    for _ in 0..2 {
        let (n, line) = rx
            .recv_timeout(std::time::Duration::from_secs(15))
            .expect("hang: no answer within 15s");
        assert!(n > 0, "server closed early");
        let v: Value = serde_json::from_str(&line).unwrap();
        assert!(v["result"].is_object(), "no result: {line}");
    }
    let s: Value = serde_json::from_str(
        &fs::read_to_string(Path::new(&run).join("cycle/surface.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(s["client"]["value"]["name"], "claude-code", "{s}");
    let _ = child.kill();
    let _ = child.wait();
}

/// A run with the new header fields fixes notes, notebook and write mode: the server reads them from the header
/// (no per-call flags), reflect notes follow the core's closed-run rule, and a looser launch flag is refused.
#[tokio::test]
async fn header_settings_drive_the_tools() {
    let g = game("mcp_header");
    let gs = g.to_str().unwrap();
    let out = pt(&["new", gs, "--preset", "learn"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let names = |t: &[rmcp::model::Tool]| t.iter().map(|t| t.name.to_string()).collect::<Vec<_>>();
    // the player reads notes (memory.read=on) but cannot write: reflect-self is the reflect role's
    let _stop = Stop::new(&run);
    let c = connect_with(&run, &g, None, &["--strict"]).await;
    assert_eq!(
        names(&c.list_all_tools().await.unwrap()),
        ["step", "look", "help", "list_notes"]
    );
    let r = call(&c, "step", json!({"action": "hold right 5"})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    c.cancel().await.unwrap();
    // reflect on the open run: the core refuses the note
    let c = connect_with(&run, &g, None, &["--role", "reflect"]).await;
    let tools = c.list_all_tools().await.unwrap();
    assert_eq!(names(&tools), ["save_note", "replace_note", "list_notes"]);
    let r = call(&c, "save_note", json!({"text": "pit at 12"})).await;
    assert_eq!(r.is_error, Some(true));
    assert!(
        text(&r).contains("only after the run is closed"),
        "{}",
        text(&r)
    );
    c.cancel().await.unwrap();
    assert!(pt(&["act", &run, "--game", gs, "quit"]).status.success());
    let c = connect_with(&run, &g, None, &["--role", "reflect"]).await;
    let r = call(&c, "save_note", json!({"text": "pit at 12"})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    c.cancel().await.unwrap();
    // a notebook the header does not name is refused at launch
    let other = g.join("other.jsonl");
    let out = Std::new(BIN)
        .args([
            "mcp",
            "--run",
            &run,
            "--game",
            gs,
            "--notebook",
            other.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("fork to change it"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

// ---------------------------------------------------------------- run settings the player can feel

/// A fresh game and run whose config is `toml` (the `[store]` table sets the settings on the run's row).
fn run_cfg(name: &str, toml: &str) -> (PathBuf, String) {
    run_cfg_with(name, toml, &[])
}

fn run_cfg_with(name: &str, toml: &str, extra: &[&str]) -> (PathBuf, String) {
    let g = game(name);
    let cfg = g.join("run.toml");
    fs::write(&cfg, toml).unwrap();
    let out = pt(&[
        &[
            "new",
            g.to_str().unwrap(),
            "--config",
            cfg.to_str().unwrap(),
        ],
        extra,
    ]
    .concat());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    (
        g,
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .strip_prefix("run ")
            .unwrap()
            .to_string(),
    )
}

fn surface_of(run: &str) -> Value {
    serde_json::from_str(&fs::read_to_string(Path::new(run).join("cycle/surface.json")).unwrap())
        .unwrap()
}

const BASE_INSTRUCTIONS: &str = "You play one game run with `step`. The run is fixed for this session. If a result does not arrive, send the same step again: it will not run twice.";

#[tokio::test]
async fn budget_shown_modes() {
    let mut shas = vec![];
    for mode in ["hidden", "start", "every_step"] {
        let (g, run) = run_cfg(
            &format!("mcp_budget_{mode}"),
            &format!("[store]\nstep_budget = 3\nbudget_shown = \"{mode}\"\n"),
        );
        let _stop = Stop::new(&run);
        let c = connect(&run, &g, None).await;
        let info = c.peer_info().unwrap().instructions.clone().unwrap();
        let mut results = vec![];
        let mut envelopes = vec![];
        for a in ["hold right 2", "hold right 2", "hold right 2"] {
            let r = call(&c, "step", json!({"action": a})).await;
            results.push(text(&r));
            envelopes.push(envelope(&r));
        }
        // the player-facing envelope says the run closed, and only says why when the run shows its budget (the store has it either way)
        assert_eq!(
            (
                envelopes[2]["closed"].clone(),
                envelopes[0]["end_reason"].clone()
            ),
            (json!(true), Value::Null),
            "{mode}"
        );
        assert_eq!(
            envelopes[2]["end_reason"],
            if mode == "hidden" {
                Value::Null
            } else {
                json!("step_budget")
            },
            "{mode}: {}",
            envelopes[2]
        );
        assert!(
            !envelopes.iter().any(|e| e.to_string().contains("turn_cap")),
            "{mode}: the turn cap is never shown"
        );
        assert_eq!(
            run_row(&g).2.as_deref(),
            Some("step_budget"),
            "{mode}: the store records the reason either way"
        );
        let look = text(&call(&c, "look", json!({})).await);
        c.cancel().await.unwrap();
        assert!(
            !look.contains("Steps left") && !results[2].contains("Steps left"),
            "{mode}: the closing step and a look carry no budget line"
        );
        match mode {
            "hidden" => {
                assert_eq!(info, BASE_INSTRUCTIONS);
                assert!(
                    results
                        .iter()
                        .all(|r| !r.contains("Steps left") && !r.contains("steps")),
                    "{results:?}"
                );
            }
            "start" => {
                assert_eq!(
                    info,
                    format!(
                        "{BASE_INSTRUCTIONS} You have 3 steps; the run ends after the last one."
                    )
                );
                assert!(
                    results.iter().all(|r| !r.contains("Steps left")),
                    "{results:?}"
                );
            }
            _ => {
                assert_eq!(info, BASE_INSTRUCTIONS);
                assert!(
                    results[0].ends_with("Steps left: 2.\n")
                        && results[1].ends_with("Steps left: 1.\n"),
                    "{results:?}"
                );
                assert!(results[2].ends_with("closed\n"), "{results:?}");
                // the line is rendered, never stored: the stored text has none
                let stored: String = rusqlite::Connection::open(g.join("runs/playtrace.db"))
                    .unwrap()
                    .query_row("SELECT group_concat(result_text, '') FROM steps", [], |r| {
                        r.get(0)
                    })
                    .unwrap_or_default();
                assert!(!stored.contains("Steps left"), "{stored}");
            }
        }
        let s = surface_of(&run);
        assert_eq!(s["settings"]["value"]["budget_shown"], mode);
        shas.push((
            s["instructions"]["sha256"].clone(),
            s["settings"]["sha256"].clone(),
            s["player_text"]["sha256"].clone(),
        ));
    }
    // the surface (hence its pin) differs per arm; the strings that do not depend on the arm are the same in all
    assert_ne!(shas[0].1, shas[1].1);
    assert_ne!(shas[1].1, shas[2].1);
    assert_ne!(shas[0].0, shas[1].0, "start changes the instructions");
    assert_eq!(shas[0].0, shas[2].0, "every_step does not");
    assert!(shas.iter().all(|s| s.2 == shas[0].2));
}

#[tokio::test]
async fn note_limit_counts_characters() {
    for (name, toml, limit) in [
        ("mcp_note_limit_10", "[store]\nnote_limit = 10\n", 10usize),
        ("mcp_note_limit_default", "", 500),
    ] {
        let (g, run) = run_cfg_with(name, toml, &["--preset", "learn-free"]);
        let _stop = Stop::new(&run);
        let nb = g.join("runs/notebook.jsonl");
        let c = connect(&run, &g, None).await;
        let desc = c
            .list_all_tools()
            .await
            .unwrap()
            .iter()
            .find(|t| t.name == "save_note")
            .unwrap()
            .description
            .clone()
            .unwrap()
            .to_string();
        assert!(
            desc.contains(&format!("in {limit} characters or fewer")),
            "{desc}"
        );
        let ok = call(&c, "save_note", json!({"text": "😀".repeat(limit)})).await;
        assert!(
            !is_err(&ok),
            "{limit} scalar values pass, emoji included: {}",
            text(&ok)
        );
        let bad = call(&c, "save_note", json!({"text": "😀".repeat(limit + 1)})).await;
        assert!(is_err(&bad), "{}", text(&bad));
        assert_eq!(
            text(&bad),
            format!(
                "error[note_too_long]: note too long: {} characters; the limit is {limit}\nnothing written\nfix: shorten the note to its one key fact",
                limit + 1
            )
        );
        assert_eq!(envelope(&bad)["error"]["code"], "note_too_long");
        assert_covered(&run, &text(&bad));
        c.cancel().await.unwrap();
        assert_eq!(
            fs::read_to_string(&nb).unwrap().lines().count(),
            1,
            "the refused note wrote nothing"
        );
        // the CLI reads the same row, so it agrees
        let o = pt(&[
            "save-note",
            "--run",
            &run,
            "--game",
            g.to_str().unwrap(),
            &"x".repeat(limit + 1),
        ]);
        assert!(
            !o.status.success() && String::from_utf8_lossy(&o.stderr).contains("note too long"),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        assert_eq!(fs::read_to_string(&nb).unwrap().lines().count(), 1);
        assert!(
            pt(&[
                "save-note",
                "--run",
                &run,
                "--game",
                g.to_str().unwrap(),
                &"x".repeat(limit)
            ])
            .status
            .success()
        );
    }
}

#[tokio::test]
async fn claims_told_changes_no_tool() {
    let mut descs = vec![];
    let mut shas = vec![];
    for (name, toml) in [
        ("mcp_claims_default", ""),
        ("mcp_claims_told", "[store]\nclaims_told = true\n"),
    ] {
        let (g, run) = run_cfg_with(name, toml, &["--preset", "learn-free"]);
        let _stop = Stop::new(&run);
        let c = connect(&run, &g, None).await;
        let notes = c
            .list_all_tools()
            .await
            .unwrap()
            .into_iter()
            .find(|t| t.name == "list_notes")
            .unwrap();
        descs.push(notes.description.unwrap().to_string());
        let _ = call(&c, "help", json!({})).await; // surface is written before the first call
        c.cancel().await.unwrap();
        shas.push(surface_of(&run)["tools"]["sha256"].clone());
    }
    assert_eq!(
        descs[0],
        "List the notes you may read for this game, newest first, each with its id.",
    );
    assert_eq!(
        (&descs[0], &shas[0]),
        (&descs[1], &shas[1]),
        "no tool speaks of claims: a new note cannot make one"
    );
}

/// Every string a session can return is in `surface.json`: the tools as served, the instructions, `help`, and each error,
/// fix line, tip and notice (the `player_text` field, which is built from the one place that defines them).
#[tokio::test]
async fn surface_covers_all_player_text() {
    let g = game_with("mcp_surface_all", &["--step-delay-ms", "300"]);
    let cfg = g.join("run.toml");
    fs::write(&cfg, "[store]\nstep_budget = 5\nbudget_shown = \"every_step\"\nclaims_told = true\nnote_limit = 20\n").unwrap();
    let out = pt(&[
        "new",
        g.to_str().unwrap(),
        "--config",
        cfg.to_str().unwrap(),
        "--preset",
        "learn-free",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let _stop = Stop::new(&run);

    // served text == the surface's
    let c = connect(&run, &g, None).await;
    let help = text(&call(&c, "help", json!({})).await);
    let s = surface_of(&run);
    let tools = c.list_all_tools().await.unwrap();
    let mut served: Vec<Value> = tools.iter().map(|t| json!({"name": t.name, "description": t.description, "inputSchema": Value::Object((*t.input_schema).clone())})).collect();
    served.sort_by_key(|t| t["name"].as_str().unwrap().to_string());
    assert_eq!(
        Value::Array(served),
        s["tools"]["value"],
        "tool names, descriptions and schemas"
    );
    assert_eq!(
        c.peer_info().unwrap().instructions.clone().unwrap(),
        s["instructions"]["value"]
    );
    assert_eq!(help, s["help"]["value"]);
    // errors a bad call gets
    for (tool, args) in [
        ("step", json!({"action": "  "})),
        ("step", json!({"action": "x".repeat(2001)})),
        ("step", json!({"action": "jump"})),
        ("step", json!({"action": "hold nope 3"})),
        ("step", json!({"action": "hold right"})),
        ("step", json!({"action": "look; hold right 1"})),
        ("step", json!({"nope": 1})),
        ("look", json!({"x": 1})),
        ("save_note", json!({"text": "x", "retract": true})),
        ("replace_note", json!({"id": "zz", "text": "x"})),
        ("replace_note", json!({"id": "deadbeef", "text": "x"})),
        ("replace_note", json!({"id": "deadbeef"})),
        ("save_note", json!({"text": "x".repeat(21)})),
        ("save_note", json!({"text": ""})),
        ("save_note", json!({"text": "a\nb"})),
        ("replace_note", json!({"id": "deadbeef", "text": "x"})),
        ("list_notes", json!({"x": 1})),
    ] {
        let r = call(&c, tool, args.clone()).await;
        assert!(is_err(&r), "{tool} {args}: {}", text(&r));
        assert_covered(&run, &text(&r));
    }
    // the cases the review named, each EXACTLY as the table renders it (the run is at tick 0 and has played nothing)
    let ran0 = say(&run, "NOTHING_RAN", &[("tick", "0")]);
    let exact = [
        (
            "step",
            json!({"action": "look"}),
            three(
                &run,
                "usage",
                &say(&run, "D_LOOK_AS_STEP", &[]),
                &ran0,
                "FIX_USAGE",
            ),
        ),
        (
            "step",
            json!({"action": "help"}),
            three(
                &run,
                "usage",
                &say(&run, "D_HELP_AS_STEP", &[]),
                &ran0,
                "FIX_USAGE",
            ),
        ),
        (
            "step",
            json!({"action": "hash"}),
            three(
                &run,
                "usage",
                &say(&run, "D_READ_NOT_AVAILABLE", &[("action", "hash")]),
                &ran0,
                "FIX_USAGE",
            ),
        ),
        (
            "step",
            json!({"action": "layout"}),
            three(
                &run,
                "usage",
                &say(&run, "D_READ_NOT_AVAILABLE", &[("action", "layout")]),
                &ran0,
                "FIX_USAGE",
            ),
        ),
        (
            "step",
            json!({"action": "quit"}),
            three(
                &run,
                "usage",
                &say(&run, "D_QUIT_AS_STEP", &[]),
                &ran0,
                "FIX_USAGE",
            ),
        ),
        (
            "step",
            json!({"action": "  "}),
            three(
                &run,
                "usage",
                &say(&run, "EMPTY_ACTION", &[]),
                &ran0,
                "EMPTY_ACTION_FIX",
            ),
        ),
        (
            "step",
            json!({"nope": 1}),
            three(
                &run,
                "usage",
                &say(
                    &run,
                    "BAD_ARGS_UNKNOWN_FIELD",
                    &[("tool", "step"), ("field", "nope")],
                ),
                &ran0,
                "STEP_HINT",
            ),
        ),
        (
            "step",
            json!({}),
            three(
                &run,
                "usage",
                &say(
                    &run,
                    "BAD_ARGS_MISSING_FIELD",
                    &[("tool", "step"), ("field", "action")],
                ),
                &ran0,
                "STEP_HINT",
            ),
        ),
        (
            "step",
            json!({"action": 5}),
            three(
                &run,
                "usage",
                &say(
                    &run,
                    "BAD_ARGS_WRONG_TYPE",
                    &[("tool", "step"), ("path", "action")],
                ),
                &ran0,
                "STEP_HINT",
            ),
        ),
        (
            "look",
            json!({"x": 1}),
            three(
                &run,
                "usage",
                &say(
                    &run,
                    "BAD_ARGS_UNKNOWN_FIELD",
                    &[("tool", "look"), ("field", "x")],
                ),
                &ran0,
                "NO_ARGS_HINT",
            ),
        ),
        (
            "save_note",
            json!({"text": "x", "replaces": "None"}),
            three(
                &run,
                "usage",
                &say(
                    &run,
                    "BAD_ARGS_UNKNOWN_FIELD",
                    &[("tool", "save_note"), ("field", "replaces")],
                ),
                &ran0,
                "NOTE_HINT",
            ),
        ),
        (
            "replace_note",
            json!({"id": "None", "text": "x"}),
            three(
                &run,
                "usage",
                &say(
                    &run,
                    "NOTE_BAD_ID",
                    &[("tool", "replace_note"), ("field", "id")],
                ),
                &ran0,
                "REPLACE_NOTE_HINT",
            ),
        ),
        (
            "save_note",
            json!({"text": "x".repeat(21)}),
            three(
                &run,
                "note_too_long",
                &say(&run, "NOTE_TOO_LONG", &[("len", "21"), ("limit", "20")]),
                &say(&run, "NOTHING_WRITTEN", &[]),
                "FIX_NOTE_TOO_LONG",
            ),
        ),
    ];
    for (tool, args, want) in exact {
        let r = call(&c, tool, args.clone()).await;
        assert!(is_err(&r), "{tool} {args}");
        assert_eq!(text(&r), want, "{tool} {args}");
    }
    // a notes block, exactly as the table renders it: a note shows in `note`'s echo, `notes` and the next view (this arm tells claims)
    let echo = text(&call(&c, "save_note", json!({"text": "jump is high"})).await);
    let id = echo.split(' ').nth(1).unwrap().to_string();
    let tag = tpl(&run, "TAG_UNCHECKED");
    assert_eq!(
        echo,
        format!(
            "{}\n",
            say(
                &run,
                "NOTE_ECHO",
                &[
                    ("verb", &tpl(&run, "NOTED")),
                    ("id", &id),
                    ("tag", &tag),
                    ("fact", "jump is high")
                ]
            )
        )
    );
    assert_eq!(
        text(&call(&c, "list_notes", json!({})).await),
        format!(
            "{}\n{}\n",
            say(&run, "NOTES_COUNT", &[("shown", "1"), ("total", "1")]),
            say(
                &run,
                "NOTES_LIST_LINE",
                &[
                    ("id", &id),
                    ("tag", &tag),
                    ("fact", "jump is high"),
                    ("by", "agent"),
                    ("mark", "")
                ]
            )
        )
    );
    let block = format!(
        "{}\n{}",
        say(&run, "NOTES_HEADER", &[("shown", "1"), ("total", "1")]),
        say(
            &run,
            "NOTES_BLOCK_LINE",
            &[("id", &id), ("tag", &tag), ("fact", "jump is high")]
        )
    );
    let look = text(&call(&c, "look", json!({})).await);
    assert!(look.contains(&format!("\n{block}\n")), "{look}");
    // a second call while one runs
    let rs = tokio::join!(
        call(&c, "step", json!({"action": "hold right 2"})),
        call(&c, "look", json!({})),
        call(&c, "help", json!({}))
    );
    let all = [rs.0, rs.1, rs.2];
    let busy: Vec<String> = all.iter().filter(|r| is_err(r)).map(text).collect();
    assert!(!busy.is_empty() && busy.len() < 3, "{busy:?}");
    let steps_in = n_steps(&g); // the step may have been the one refused
    assert!(steps_in <= 1);
    busy.iter().for_each(|t| assert_covered(&run, t));
    c.cancel().await.unwrap();

    // a client that missed a result, another session, the end of the budget (Raw checks every error it gets)
    let mut a = Raw::start(&run, &g, &[]);
    // an unknown tool name is the one protocol-level error: its message is the table's
    assert_eq!(
        a.protocol_error("nope", json!({})),
        say(
            &run,
            "UNKNOWN_TOOL",
            &[
                ("name", "nope"),
                (
                    "names",
                    "step, look, help, save_note, replace_note, list_notes"
                )
            ]
        )
    );
    // a new connector holds the last result unseen: send it once more to see it, then a different action (that runs)
    if steps_in == 1 {
        assert!(!a.step("hold right 2").0);
    }
    let (_, t) = a.step("hold right 3");
    let left = 4 - steps_in;
    assert!(t.ends_with(&format!("Steps left: {left}.\n")), "{t}");
    let id = a.call("step", json!({"action": "hold right 2"}));
    let _ = a.result(id);
    a.write(&[Raw::cancel_line(id)]);
    std::thread::sleep(Duration::from_millis(300));
    assert!(a.step("hold left 1").1.starts_with(UNSEEN));
    assert!(
        pt(&["act", &run, "--game", g.to_str().unwrap(), "hold right 1"])
            .status
            .success()
    );
    assert!(a.step("hold left 1").1.starts_with("error[run_changed]"));
    let _ = a.say("look", json!({}));
    let t = (0..3)
        .map(|_| a.step("hold left 1").1)
        .find(|t| t.ends_with("closed\n"))
        .expect("the budget ends the run");
    assert!(!t.contains("Steps left"), "{t}");
    assert!(a.step("hold left 1").1.starts_with("error[run_closed]"));
    // the tip after many tiny waits
    let (g2, run2) = new_run("mcp_surface_tip");
    let _stop2 = Stop::new(&run2);
    let mut b = Raw::start(&run2, &g2, &[]);
    let tipped = (0..12)
        .map(|_| b.step("wait 1").1)
        .find(|t| t.contains("tip: "))
        .expect("a tip after 10 tiny waits");
    let tip = tipped.lines().find(|l| l.starts_with("tip: ")).unwrap();
    assert!(
        registry(&run2)
            .iter()
            .any(|(k, t)| k == "IDLE_TIP" && fits(t, tip)),
        "{tip}"
    );
}

/// The death lines and the over-cap message, each EXACTLY as the table renders it, through the connector.
/// `TOOL_CALL_FAILED` is the one entry a player cannot provoke from outside (the harness's own failure to run a tool: the cause goes to stderr), and the `OP_*` entries
/// are the operator's wording of a daemon socket request only a non-connector client sends: tests/daemon.rs provokes each with its exact text.
#[tokio::test]
async fn death_and_over_cap_are_the_tables_words() {
    let g = game("mcp_surface_death");
    let out = pt(&["new", g.to_str().unwrap(), "--start", "story"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let _stop = Stop::new(&run);
    let mut a = Raw::start(&run, &g, &[]);
    let _ = a.say("look", json!({}));
    let (err, t) = a.step("hold right 10; hold right 100; wait 5");
    assert!(
        !err && t.contains(&format!("{}\n", say(&run, "DIED", &[("n", "1")]))),
        "{t}"
    );
    let (err, t) = a.step("hold right 40");
    assert!(!err && t.contains(&say(&run, "DIED_CUT", &[])), "{t}");
    let (err, t) = a.step("wait 99999");
    assert!(err, "{t}");
    let want = say(
        &run,
        "G_TOO_LONG_ACTION",
        &[("cap", "36000"), ("secs", "600"), ("asked", "99999")],
    );
    assert!(t.starts_with(&format!("error[usage]: {want}\n")), "{t}");
    // arguments that are not an object never reach the tool: the MCP layer refuses them as a protocol error before it (so BAD_ARGS_GENERIC is provoked, with its exact text,
    // by the in-process unit test `bad_arguments_are_in_our_words_not_serdes` only)
    assert_eq!(
        a.protocol_error("step", json!("not an object")),
        "tools/call"
    );
}

/// The `help` a tool transport serves does not offer `quit`, `hash` or `layout`; the surface records both variants.
#[tokio::test]
async fn help_on_the_connector_offers_no_quit() {
    let (g, run) = new_run("mcp_help_variants");
    let _stop = Stop::new(&run);
    let c = connect(&run, &g, None).await;
    let served = text(&call(&c, "help", json!({})).await);
    for gone in ["quit ", "hash ", "layout ", "look [json]"] {
        assert!(
            !served.lines().any(|l| l.starts_with(gone)),
            "{gone:?} in {served}"
        );
    }
    assert!(
        served.contains("look and help are tools of their own, not inputs"),
        "{served}"
    );
    let v = &surface_of(&run)["help_variants"]["value"];
    let (shell, tools) = (v["shell"].as_str().unwrap(), v["tools"].as_str().unwrap());
    assert!(
        shell.lines().any(|l| l.starts_with("quit "))
            && !tools.lines().any(|l| l.starts_with("quit "))
    );
    assert!(
        served.starts_with(tools),
        "the served help is the tools variant (plus the run's own hints)"
    );
    c.cancel().await.unwrap();
}

#[test]
fn surface_text_differs_per_arm_and_not_otherwise() {
    // two runs of the same settings have the same player_text; the field does not depend on the arm
    let mut sha = vec![];
    for (i, toml) in ["", "[store]\nbudget_shown = \"start\"\nstep_budget = 4\n"]
        .iter()
        .enumerate()
    {
        let (g, run) = run_cfg(&format!("mcp_surface_arm_{i}"), toml);
        let _stop = Stop::new(&run);
        let mut s = Raw::start(&run, &g, &[]);
        let _ = s.say("help", json!({}));
        let v = surface_of(&run);
        sha.push((
            v["player_text"]["sha256"].clone(),
            v["instructions"]["sha256"].clone(),
            v["settings"]["sha256"].clone(),
        ));
    }
    assert_eq!(sha[0].0, sha[1].0);
    assert_ne!(sha[0].1, sha[1].1);
    assert_ne!(sha[0].2, sha[1].2);
}

#[test]
fn run_child_refuses_a_tool_timeout_below_what_the_run_needs() {
    let (_g, run) = new_run("mcp_run_child_timeout");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("players/claude-mcp/run-child.sh");
    let need = String::from_utf8(pt(&["mcp-timeouts", &run]).stdout)
        .unwrap()
        .trim()
        .to_string();
    let go = |t: &str| {
        Std::new("/bin/bash")
            .arg(&script)
            .args(["1", "x"])
            .env("PLAYTRACE_BIN", BIN)
            .env("PLAYTRACE_RUN", &run)
            .env("MCP_TOOL_TIMEOUT", t)
            .env("PLAYTRACE_MODEL", "haiku")
            .env("PATH", "/nonexistent")
            .output()
            .unwrap()
    };
    let o = go("1000");
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        !o.status.success() && err.contains("below the") && err.contains(&need),
        "{err}"
    );
    // at the computed value it goes on (to `claude`, which is not on this PATH)
    let o = go(&need);
    assert!(
        !String::from_utf8_lossy(&o.stderr).contains("below the"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
}

#[test]
fn mcp_timeouts_scales_with_step_deadline() {
    let (g, default_run) = new_run("mcp_timeouts_default");
    let default_ms: u64 = String::from_utf8(pt(&["mcp-timeouts", &default_run]).stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    let cfg = g.join("runs/slow.toml");
    std::fs::write(&cfg, "[store]\nstep_deadline_secs = 900\n").unwrap();
    let out = pt(&[
        "new",
        g.to_str().unwrap(),
        "--start",
        "level1",
        "--config",
        cfg.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let slow_run = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let slow_ms: u64 = String::from_utf8(pt(&["mcp-timeouts", &slow_run]).stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    assert!(
        slow_ms > default_ms && slow_ms > 900_000,
        "default={default_ms} slow={slow_ms}"
    );
}

#[test]
fn new_connector_on_a_forked_run_has_no_pending_result() {
    let (g, run) = new_run("mcp_fork_child");
    let _stop = Stop::new(&run);
    let mut p = Raw::start(&run, &g, &[]);
    assert!(!p.step("hold right 6").0 && !p.step("hold left 4").0);
    drop(p);
    let out = pt(&["fork", &run, "--at", "6", "--game", g.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let child = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("run "))
        .unwrap()
        .to_string();
    let _stop_child = Stop::new(&child);
    let played = |g: &Path| {
        rusqlite::Connection::open(g.join("runs/playtrace.db")).unwrap().query_row("SELECT count(*) FROM steps WHERE run_id = (SELECT id FROM runs WHERE parent_run IS NOT NULL)", [], |r| r.get::<_, i64>(0)).unwrap()
    };
    let inherited = played(&g);
    // the child holds the parent's first step; its player has played nothing, so its first step runs
    let mut s = Raw::start(&child, &g, &[]);
    let (err, t) = s.step("hold left 2");
    assert!(
        !err && !t.starts_with("error"),
        "no unseen_result on a run that has played nothing: {t}"
    );
    assert_eq!(played(&g), inherited + 1);
    drop(s);
    // a new connector on the same child now shows that step as the last result
    let mut s = Raw::start(&child, &g, &[]);
    let (err, t) = s.step("hold up 3");
    assert!(
        err && t.starts_with(UNSEEN) && t.contains("tick 8\n"),
        "{t}"
    );
    assert_eq!(played(&g), inherited + 1, "the other action did not run");
    let (err, t) = s.step("hold left 2");
    assert!(!err, "{t}");
}

/// Status tags in the NOTES block, `note`'s echo and `notes` appear only when the run's plan says players are told their claims
/// are checked (default: not told). The operator's own view always has them, so the harness's checking is visible there.
#[tokio::test]
async fn notes_show_status_tags_only_when_claims_are_told() {
    for (name, toml, told) in [
        ("mcp_tags_default", "", false),
        ("mcp_tags_told", "[store]\nclaims_told = true\n", true),
    ] {
        let (g, run) = run_cfg_with(name, toml, &["--preset", "learn-free"]);
        let _stop = Stop::new(&run);
        let c = connect(&run, &g, None).await;
        let _ = call(&c, "help", json!({})).await; // writes surface.json
        let tag = tpl(&run, "TAG_UNCHECKED");
        let echo = text(&call(&c, "save_note", json!({"text": "jump is high"})).await);
        let id = echo.split(' ').nth(1).unwrap().to_string();
        let verb = tpl(&run, "NOTED");
        let (want_echo, want_list, want_block) = if told {
            (
                say(
                    &run,
                    "NOTE_ECHO",
                    &[
                        ("verb", &verb),
                        ("id", &id),
                        ("tag", &tag),
                        ("fact", "jump is high"),
                    ],
                ),
                say(
                    &run,
                    "NOTES_LIST_LINE",
                    &[
                        ("id", &id),
                        ("tag", &tag),
                        ("fact", "jump is high"),
                        ("by", "agent"),
                        ("mark", ""),
                    ],
                ),
                say(
                    &run,
                    "NOTES_BLOCK_LINE",
                    &[("id", &id), ("tag", &tag), ("fact", "jump is high")],
                ),
            )
        } else {
            (
                say(
                    &run,
                    "NOTE_ECHO_UNTAGGED",
                    &[("verb", &verb), ("id", &id), ("fact", "jump is high")],
                ),
                say(
                    &run,
                    "NOTES_LIST_LINE_UNTAGGED",
                    &[
                        ("id", &id),
                        ("fact", "jump is high"),
                        ("by", "agent"),
                        ("mark", ""),
                    ],
                ),
                say(
                    &run,
                    "NOTES_BLOCK_LINE_UNTAGGED",
                    &[("id", &id), ("fact", "jump is high")],
                ),
            )
        };
        assert_eq!(echo, format!("{want_echo}\n"), "told={told}");
        let count = say(&run, "NOTES_COUNT", &[("shown", "1"), ("total", "1")]);
        assert_eq!(
            text(&call(&c, "list_notes", json!({})).await),
            format!("{count}\n{want_list}\n"),
            "told={told}"
        );
        let header = say(&run, "NOTES_HEADER", &[("shown", "1"), ("total", "1")]);
        let look = text(&call(&c, "look", json!({})).await);
        assert!(
            look.contains(&format!("\n{header}\n{want_block}\n")),
            "told={told}: {look}"
        );
        let step = text(&call(&c, "step", json!({"action": "hold right 2"})).await);
        assert!(
            step.contains(&format!("\n{header}\n{want_block}\n")),
            "told={told}: {step}"
        );
        assert_eq!(
            look.contains(&tag) || step.contains(&tag),
            told,
            "a hidden tag appears nowhere in what the player reads"
        );
        c.cancel().await.unwrap();
        // the Bash-transport player reads the same rule: `act` and `notes` under the role
        let act = pt_env(
            &["act", &run, "--game", g.to_str().unwrap(), "hold right 2"],
            &[("PLAYTRACE_ROLE", "player")],
        );
        assert_eq!(
            String::from_utf8_lossy(&act.stdout).contains(&tag),
            told,
            "act under the role, told={told}"
        );
        let json_out = pt_env(
            &[
                "list-notes",
                "--game",
                g.to_str().unwrap(),
                "--run",
                &run,
                "--json",
            ],
            &[("PLAYTRACE_ROLE", "player")],
        );
        let line: Value =
            serde_json::from_slice(json_out.stdout.split(|b| *b == b'\n').next().unwrap()).unwrap();
        assert_eq!(
            line["status"],
            if told { json!(tag) } else { Value::Null },
            "notes --json under the role"
        );
        // the operator (no role) always sees the status: the harness checks claims whatever the player is told
        let op = pt(&["list-notes", "--game", g.to_str().unwrap(), "--run", &run]);
        assert!(
            String::from_utf8_lossy(&op.stdout).contains(&tag),
            "{}",
            String::from_utf8_lossy(&op.stdout)
        );
        // `notes --check` under a player role: refused unless the run says its claims are checked; nothing printed hints at a check. The operator's view is unchanged.
        let chk = pt_env(
            &[
                "list-notes",
                "--game",
                g.to_str().unwrap(),
                "--run",
                &run,
                "--check",
            ],
            &[("PLAYTRACE_ROLE", "player")],
        );
        let (o, e) = (
            String::from_utf8_lossy(&chk.stdout),
            String::from_utf8_lossy(&chk.stderr),
        );
        if told {
            assert!(chk.status.success(), "{e}");
        } else {
            assert!(
                !chk.status.success()
                    && o.is_empty()
                    && e.contains("`--check` is not available here"),
                "{o} {e}"
            );
            assert!(!e.contains("contradicted") && !e.contains("warning"), "{e}");
        }
        let opc = pt(&[
            "list-notes",
            "--game",
            g.to_str().unwrap(),
            "--run",
            &run,
            "--check",
        ]);
        assert!(
            opc.status.success() && String::from_utf8_lossy(&opc.stdout).contains(&tag),
            "the operator's --check: {}",
            String::from_utf8_lossy(&opc.stderr)
        );
    }
}

/// `PLAYTRACE_NOTE_SOURCE` set for the connector stamps a note written through the `note` tool (the flag is refused for a player).
#[tokio::test]
async fn a_connector_started_with_a_note_source_stamps_its_notes() {
    let (g, run) = run_cfg_with("mcp_note_source", "", &["--preset", "learn-free"]);
    let _stop = Stop::new(&run);
    let c = connect_env(
        &run,
        &g,
        None,
        &[],
        &[("PLAYTRACE_NOTE_SOURCE", "method-x")],
    )
    .await;
    assert!(!is_err(
        &call(&c, "save_note", json!({"text": "from a method"})).await
    ));
    c.cancel().await.unwrap();
    let nb = fs::read_to_string(g.join("runs/notebook.jsonl")).unwrap();
    let e: Value = serde_json::from_str(nb.lines().last().unwrap()).unwrap();
    assert_eq!(
        (e["fact"].as_str(), e["source"].as_str()),
        (Some("from a method"), Some("method-x"))
    );
    // without it the source is derived from the run's memory.write
    let c = connect(&run, &g, None).await;
    assert!(!is_err(
        &call(&c, "save_note", json!({"text": "derived"})).await
    ));
    c.cancel().await.unwrap();
    let nb = fs::read_to_string(g.join("runs/notebook.jsonl")).unwrap();
    let e: Value = serde_json::from_str(nb.lines().last().unwrap()).unwrap();
    assert_eq!(e["source"], "play");
    // a player at a shell sets the variable itself: the CLI under a player role does not read it, so the note gets the derived source
    let o = pt_env(
        &[
            "save-note",
            "--run",
            &run,
            "--game",
            g.to_str().unwrap(),
            "shell player note",
        ],
        &[
            ("PLAYTRACE_ROLE", "player"),
            ("PLAYTRACE_NOTE_SOURCE", "forged"),
        ],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let nb = fs::read_to_string(g.join("runs/notebook.jsonl")).unwrap();
    let e: Value = serde_json::from_str(nb.lines().last().unwrap()).unwrap();
    assert_eq!(
        (e["fact"].as_str(), e["source"].as_str()),
        (Some("shell player note"), Some("play"))
    );
    // nor does the internal option work for it: it is accepted only on a tool transport
    let o = pt_env(
        &[
            "save-note",
            "--run",
            &run,
            "--game",
            g.to_str().unwrap(),
            "--mcp-source",
            "forged",
            "again",
        ],
        &[("PLAYTRACE_ROLE", "player")],
    );
    assert!(
        !o.status.success() && String::from_utf8_lossy(&o.stderr).contains("set by the harness"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    // an operator (no role) still passes the flag or the variable, as the harness does for a note method
    let o = pt_env(
        &[
            "save-note",
            "--run",
            &run,
            "--game",
            g.to_str().unwrap(),
            "operator note",
        ],
        &[("PLAYTRACE_NOTE_SOURCE", "method-y")],
    );
    assert!(o.status.success());
    let nb = fs::read_to_string(g.join("runs/notebook.jsonl")).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(nb.lines().last().unwrap()).unwrap()["source"],
        "method-y"
    );
}

/// The note limit counts Unicode scalar values (a combining mark is one, so `e` + U+0301 is two), and the bytes of the line are
/// measured against the text as it is written: a note of quotes (escaped to two bytes each) is not refused for its escapes.
#[tokio::test]
async fn note_size_counts_scalar_values_and_escaped_text() {
    let (g, run) = run_cfg_with(
        "mcp_note_size",
        "[store]\nnote_limit = 10\n",
        &["--preset", "learn-free"],
    );
    let _stop = Stop::new(&run);
    let c = connect(&run, &g, None).await;
    let five = "e\u{301}".repeat(5);
    assert_eq!(five.chars().count(), 10);
    assert!(
        !is_err(&call(&c, "save_note", json!({"text": five})).await),
        "ten scalar values, five on screen"
    );
    let bad = call(&c, "save_note", json!({"text": format!("{five}e")})).await;
    assert!(
        is_err(&bad) && text(&bad).contains("note too long: 11 characters; the limit is 10"),
        "{}",
        text(&bad)
    );
    c.cancel().await.unwrap();
    let (g, run) = run_cfg_with(
        "mcp_note_escaped",
        "[store]\nnote_limit = 4000\n",
        &["--preset", "learn-free"],
    );
    let _stop2 = Stop::new(&run);
    let c = connect(&run, &g, None).await;
    let r = call(&c, "save_note", json!({"text": "\"".repeat(4000)})).await;
    assert!(
        !is_err(&r),
        "4000 quotes are 8000 bytes escaped and still a note: {}",
        text(&r)
    );
    c.cancel().await.unwrap();
    assert_eq!(
        fs::read_to_string(g.join("runs/notebook.jsonl"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

/// A stored run whose settings cannot be read does not write a note under a made-up limit: the database error is the answer.
#[test]
fn a_database_error_reading_the_note_limit_refuses_the_note() {
    let (g, run) = run_cfg_with("mcp_note_db_error", "", &["--preset", "learn-free"]);
    let nb = g.join("runs/notebook.jsonl");
    assert!(
        pt(&[
            "save-note",
            "--run",
            &run,
            "--game",
            g.to_str().unwrap(),
            "fine"
        ])
        .status
        .success()
    );
    fs::write(g.join("runs/playtrace.db"), b"this is not a database").unwrap();
    let o = pt(&[
        "save-note",
        "--run",
        &run,
        "--game",
        g.to_str().unwrap(),
        "after",
    ]);
    assert!(
        !o.status.success(),
        "a note was written under the default limit"
    );
    assert_eq!(
        fs::read_to_string(&nb).unwrap().lines().count(),
        1,
        "nothing written"
    );
}

/// With `every_step`, a forked run counts the steps its own player has played, not the ones it inherited.
#[test]
fn every_step_on_a_forked_run_ignores_inherited_steps() {
    let (g, run) = run_cfg(
        "mcp_fork_every_step",
        "[store]\nstep_budget = 4\nbudget_shown = \"every_step\"\n",
    );
    let _stop = Stop::new(&run);
    let mut p = Raw::start(&run, &g, &[]);
    let (_, t) = p.step("hold right 6");
    assert!(t.ends_with("Steps left: 3.\n"), "{t}");
    let (_, t) = p.step("hold left 4");
    assert!(t.ends_with("Steps left: 2.\n"), "{t}");
    drop(p);
    let out = pt(&["fork", &run, "--at", "6", "--game", g.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let child = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("run "))
        .unwrap()
        .to_string();
    let _stop_child = Stop::new(&child);
    // the child holds one inherited step; its player has played none, so it has all 4 to play: the first leaves 3, not 2
    let mut s = Raw::start(&child, &g, &[]);
    let (err, t) = s.step("hold left 2");
    assert!(!err && t.ends_with("Steps left: 3.\n"), "{t}");
    let (_, t) = s.step("hold left 2");
    assert!(t.ends_with("Steps left: 2.\n"), "{t}");
}

/// A new connector holds the run's last result unseen, unless the launcher says the player's thread was resumed
/// (`PLAYTRACE_RESUMED=1`, `codex exec resume`). A resync in that session still marks it unseen.
#[tokio::test]
async fn a_resumed_connector_does_not_hold_the_last_result_unseen() {
    let (g, run) = new_run("mcp_resumed");
    let _stop = Stop::new(&run);
    let c = connect(&run, &g, None).await;
    assert!(!is_err(
        &call(&c, "step", json!({"action": "hold right 2"})).await
    ));
    c.cancel().await.unwrap();
    let c = connect(&run, &g, None).await;
    assert!(text(&call(&c, "step", json!({"action": "hold right 3"})).await).starts_with(UNSEEN));
    c.cancel().await.unwrap();
    let c = connect_env(&run, &g, None, &[], &[("PLAYTRACE_RESUMED", "1")]).await;
    let r = call(&c, "step", json!({"action": "hold right 3"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    assert!(
        pt(&["act", &run, "--game", g.to_str().unwrap(), "hold right 1"])
            .status
            .success()
    );
    assert!(
        text(&call(&c, "step", json!({"action": "hold left 1"})).await)
            .starts_with("error[run_changed]")
    );
    assert!(text(&call(&c, "step", json!({"action": "hold left 1"})).await).starts_with(UNSEEN));
    c.cancel().await.unwrap();
}
