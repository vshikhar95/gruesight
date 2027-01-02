//! `gruesight play` against a scripted local OpenAI-compatible mock server (no network).

use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command as Std;
use std::sync::{Arc, Mutex};

const BIN: &str = env!("CARGO_BIN_EXE_gruesight");

fn pt(args: &[&str]) -> std::process::Output {
    Std::new(BIN)
        .args(args)
        .env_remove("OPENROUTER_API_KEY")
        .output()
        .unwrap()
}

/// Stops the run's daemon when the test ends (the player layer starts one the first time it is used).
struct Stop(String);
impl Drop for Stop {
    fn drop(&mut self) {
        let _ = Std::new(BIN).args(["daemon", "stop", &self.0]).output();
    }
}

fn new_run(name: &str) -> (PathBuf, String) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mock = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py");
    fs::write(
        dir.join("gruesight.toml"),
        format!(
            "adapter = [\"python3\", {:?}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n",
            mock.to_str().unwrap()
        ),
    )
    .unwrap();
    let out = pt(&["new", dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    (
        dir,
        stdout
            .lines()
            .next()
            .unwrap()
            .strip_prefix("run ")
            .unwrap()
            .to_string(),
    )
}

fn call_reply(id: &str, tool: &str, args: &str) -> Value {
    json!({"model": "mock-reported", "choices": [{"finish_reason": "tool_calls", "message": {"role": "assistant", "content": null,
        "tool_calls": [{"id": id, "type": "function", "function": {"name": tool, "arguments": args}}]}}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 2}})
}

fn text_reply(t: &str) -> Value {
    json!({"model": "mock-reported", "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": t}}], "usage": {"prompt_tokens": 10, "completion_tokens": 3}})
}

/// Serves `script` one reply per request (then a text reply); returns (base url, received request bodies).
fn mock(script: Vec<Value>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", l.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(vec![]));
    let s = seen.clone();
    std::thread::spawn(move || {
        let mut script = script.into_iter();
        while let Ok((mut sock, _)) = l.accept() {
            let mut buf = Vec::new();
            let mut tmp = [0u8; 8192];
            let body = loop {
                let n = sock.read(&mut tmp).unwrap_or(0);
                buf.extend_from_slice(&tmp[..n]);
                let txt = String::from_utf8_lossy(&buf).to_string();
                if let Some(h) = txt.find("\r\n\r\n") {
                    let len = txt[..h]
                        .lines()
                        .find_map(|l| {
                            l.to_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if buf.len() >= h + 4 + len {
                        break buf[h + 4..h + 4 + len].to_vec();
                    }
                }
                if n == 0 {
                    break vec![];
                }
            };
            // a GET is OpenRouter's model list, not a line of the script
            let first = String::from_utf8_lossy(&buf)
                .lines()
                .next()
                .unwrap_or("")
                .to_string();
            let get = |p: &str| first.starts_with(&format!("GET {p}"));
            if get("/v1/models") {
                let r = r#"{"data":[{"id":"mock/tool:free","context_length":1000,"supported_parameters":["tools"]}]}"#.to_string();
                let _ = write!(
                    sock,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{r}",
                    r.len()
                );
                continue;
            }
            s.lock()
                .unwrap()
                .push(serde_json::from_slice(&body).unwrap_or(Value::Null));
            let r = script
                .next()
                .unwrap_or_else(|| text_reply("done"))
                .to_string();
            let _ = write!(
                sock,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{r}",
                r.len()
            );
        }
    });
    (base, seen)
}

fn play(run: &str, game: &Path, base: &str, extra: &[&str]) -> std::process::Output {
    let mut a = vec![
        "play",
        "--run",
        run,
        "--game",
        game.to_str().unwrap(),
        "--provider",
        "local",
        "--base-url",
        base,
        "--model",
        "mock",
    ];
    a.extend_from_slice(extra);
    pt(&a)
}

/// A message's text: the wire format allows a string or a list of text parts.
fn content(m: &Value) -> String {
    match &m["content"] {
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect(),
        c => c.as_str().unwrap_or_default().to_string(),
    }
}

fn tool_texts(req: &Value) -> Vec<String> {
    req["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(content)
        .collect()
}

/// The run's stored turns: model asked for, model that answered, reply, and its calls as `[tool, args, is_error, step]`.
fn turns(run: &str) -> Vec<Vec<Value>> {
    let c =
        rusqlite::Connection::open(Path::new(run).parent().unwrap().join("gruesight.db")).unwrap();
    let mut q = c
        .prepare("SELECT model_requested, model_reported, reply_text, (SELECT json_group_array(json_array(tool, args_json, is_error, step_seq)) FROM turn_calls k WHERE k.run_id = t.run_id AND k.turn_n = t.n) FROM model_turns t WHERE run_id = ?1 ORDER BY n")
        .unwrap();
    let id = fs::read_to_string(Path::new(run).join("run.id")).unwrap();
    q.query_map([id.trim()], |r| {
        (0..4)
            .map(|i| {
                Ok(r.get::<_, Option<String>>(i)?
                    .map_or(Value::Null, Value::from))
            })
            .collect()
    })
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

#[test]
fn plays_a_scripted_session() {
    let (g, run) = new_run("play_session");
    let _stop = Stop(run.clone());
    let mut thinking = text_reply("I moved right.");
    thinking["choices"][0]["message"]["reasoning_content"] = json!("MY-THOUGHT");
    let cli_look = pt(&["act", &run, "--game", g.to_str().unwrap(), "look"]);
    let (base, seen) = mock(vec![
        call_reply("c1", "look", "{}"),
        call_reply("c2", "step", "{bad json"),
        call_reply("c3", "step", r#"{"action":"hold right 5"}"#),
        thinking,
    ]);
    let out = play(&run, &g, &base, &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("stop: model_done")
            && stdout.contains("1 acts")
            && stdout.contains("mock-reported"),
        "{stdout}"
    );
    assert!(pt(&["replay", &run]).status.success());

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 4);
    let sent: Vec<Value> = seen[0]["tools"].as_array().unwrap().clone();
    assert_eq!(
        sent.iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["step", "look", "help"]
    );
    assert!(
        sent.iter().all(|t| t["function"].get("strict").is_none()),
        "the schemas go out as they are"
    );
    assert!(
        sent[0]["function"]["description"]
            .as_str()
            .unwrap()
            .starts_with("Send one action to the game")
    );
    assert_eq!(
        sent[0]["function"]["parameters"]["required"],
        json!(["action"])
    );
    assert!(content(&seen[0]["messages"][0]).contains("Use the step tool for every action."));
    // one renderer: the loop sends exactly what `gruesight prompt --template player-2` prints
    let want = |part: &str| {
        String::from_utf8(
            pt(&[
                "prompt",
                "--template",
                "player-2",
                "--transport",
                "api",
                "--acts",
                "10",
                "--part",
                part,
            ])
            .stdout,
        )
        .unwrap()
    };
    assert_eq!(
        (
            content(&seen[0]["messages"][0]),
            content(&seen[0]["messages"][1])
        ),
        (want("system"), want("user"))
    );
    // the run's budget is hidden (the default), so the prompt names no count
    assert_eq!(content(&seen[0]["messages"][1]), "Play as far as you can.");
    assert_eq!(
        tool_texts(&seen[1]),
        [String::from_utf8(cli_look.stdout).unwrap()]
    );
    assert!(
        tool_texts(&seen[2])[1]
            .starts_with("error[usage]: the arguments for `step` are not valid JSON")
    );
    assert!(!tool_texts(&seen[3])[2].contains("error["));

    let p = Path::new(&run).join("play");
    let log: Vec<Value> = fs::read_to_string(p.join("log.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(log.len(), 4);
    assert_eq!(log[2]["calls"][0]["envelope"]["tick_after"], 5);
    assert_eq!(log[1]["calls"][0]["is_error"], true);
    let tr = fs::read_to_string(p.join("transcript.jsonl")).unwrap();
    assert!(
        tr.lines().count() >= 9 && !tr.contains("MY-THOUGHT"),
        "a later call is built from the transcript"
    );
    assert_eq!(
        (&log[3]["reasoning"], log[0].get("reasoning")),
        (&json!("MY-THOUGHT"), Some(&Value::Null)),
        "the reasoning a provider returned, or null"
    );
    let cfg: Value =
        serde_json::from_str(&fs::read_to_string(p.join("config.json")).unwrap()).unwrap();
    let s = &cfg["segments"][0];
    assert_eq!(
        (
            s["from_tick"].as_u64(),
            s["to_tick"].as_u64(),
            s["template_id"].as_str()
        ),
        (Some(0), Some(5), Some("player-2"))
    );
    assert_eq!(s["totals"]["acts"], 1, "only `step` counts");
    assert_eq!(s["totals"]["tool_errors"], 1);
    assert_eq!(s["totals"]["requests"], 4);
    assert_eq!(s["stop_reason"], "model_done");
    assert!(s.get("data_policy").is_none(), "{s}");
    assert_eq!(s["tools"], json!(["step", "look", "help"]));

    // the run is open, so its turns are not stored yet; once closed they are
    assert!(turns(&run).is_empty());
    assert!(!pt(&["turns", "ingest", &run]).status.success());
    let o = pt(&["close", &run, "--reason", "quit"]);
    assert!(
        o.status.success() && !String::from_utf8_lossy(&o.stderr).contains("not stored"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(turns(&run).len(), 4, "closing it stored them");
    let o = pt(&["turns", "ingest", &run]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let said: Value = serde_json::from_slice(&o.stdout).unwrap();
    let counts: Value =
        serde_json::from_slice(&pt(&["run-counts", &run, "--json"]).stdout).unwrap();
    assert_eq!(
        (&said["turns"], &said["turns_sha256"]),
        (&json!(4), &counts["turns_sha256"])
    );
    let t = turns(&run);
    assert_eq!(
        t.iter().map(|t| t[3].clone()).collect::<Vec<_>>(),
        [
            json!([["look", "{}", 0, null]]),
            json!([["step", "{\"invalid_json\":\"{bad json\"}", 1, null]]),
            json!([["step", "{\"action\":\"hold right 5\"}", 0, 1]]),
            json!([])
        ]
        .map(|v| Value::from(v.to_string())),
        "each call with its arguments, error flag and step"
    );
    assert_eq!(
        (&t[3][0], &t[3][1], &t[3][2]),
        (
            &json!("mock"),
            &json!("mock-reported"),
            &json!("I moved right.")
        )
    );

    let surf: Value = serde_json::from_str(
        &fs::read_to_string(p.parent().unwrap().join("cycle/surface.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(surf["isolation"], "pass");
    assert_eq!(surf["transport"]["value"], "api");
    assert_eq!(
        surf["tool_names_seen"]["value"],
        json!(["help", "look", "step"]),
        "sorted"
    );
    assert_eq!(surf["client"]["value"]["name"], "gruesight-play");
    assert_eq!(surf["template_id"]["value"], "player-2");
    assert!(
        surf["help"]["value"]
            .as_str()
            .unwrap()
            .contains("hold <button>... <ticks>")
    );
}

/// `turns import` over a whole runs folder, as for the runs recorded before turns were stored.
#[test]
fn old_runs_are_imported_from_their_files() {
    let (g, run) = new_run("play_import");
    let _stop = Stop(run.clone());
    let (base, _) = mock(vec![
        call_reply("c1", "step", r#"{"action":"hold right 5"}"#),
        text_reply("I moved right."),
    ]);
    assert!(play(&run, &g, &base, &[]).status.success());
    let (dir, runs) = (
        PathBuf::from(&run),
        PathBuf::from(&run).parent().unwrap().to_path_buf(),
    );
    // an old run: closed without its turns stored, its log without the fields added since
    fs::rename(dir.join("play"), g.join("play")).unwrap();
    assert!(pt(&["close", &run, "--reason", "quit"]).status.success());
    assert!(turns(&run).is_empty());
    fs::rename(g.join("play"), dir.join("play")).unwrap();
    let log: String = fs::read_to_string(dir.join("play/log.jsonl"))
        .unwrap()
        .lines()
        .map(|l| {
            let mut v: Value = serde_json::from_str(l).unwrap();
            v.as_object_mut()
                .unwrap()
                .retain(|k, _| k != "t_wall" && k != "model_requested");
            format!("{v}\n")
        })
        .collect();
    fs::write(dir.join("play/log.jsonl"), &log).unwrap();
    // a run Claude played of which only agent.jsonl is left, one whose log is damaged, and a folder that is no run of the database
    let other = |file: &str, text: &str| {
        let out = pt(&[
            "new",
            g.to_str().unwrap(),
            "--start",
            "level1",
            "--seed",
            "0",
        ]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let r = PathBuf::from(
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .find_map(|l| l.strip_prefix("run ").map(str::to_owned))
                .unwrap(),
        );
        assert!(
            pt(&["close", r.to_str().unwrap(), "--reason", "quit"])
                .status
                .success()
        );
        fs::create_dir_all(r.join(file).parent().unwrap()).unwrap();
        fs::write(r.join(file), text).unwrap();
        r.to_str().unwrap().to_string()
    };
    let claude = other(
        "agent.jsonl",
        &format!(
            "{}\n",
            json!({"kind": "model_request", "source": "agent", "agent": "claude-code", "seq": 1, "t_wall": "2026-11-30T10:00:00.000Z", "session": "s", "model": "claude-haiku-5-5", "input_tokens": 5})
        ),
    );
    let bad = other("play/log.jsonl", "{not json\n");
    let legacy = runs.join("legacy");
    fs::create_dir_all(&legacy).unwrap();
    let all = [run.as_str(), &claude, &bad, legacy.to_str().unwrap()];
    let import = |all: &[&str]| pt(&[&["turns", "import"], all].concat());
    let o = import(&all);
    let said = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(
        !o.status.success()
            && said.contains("2 imported, 0 without player files, 1 skipped, 1 failed")
            && said.contains(&format!("{bad}: NOT imported")),
        "{said}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(
        (turns(&run).len(), turns(&claude).len(), turns(&bad).len()),
        (2, 1, 0)
    );
    assert_eq!(
        turns(&run)[0][3],
        Value::from(json!([["step", "{\"action\":\"hold right 5\"}", 0, 1]]).to_string()),
        "joined to its step"
    );
    let c = rusqlite::Connection::open(runs.join("gruesight.db")).unwrap();
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM model_turns WHERE parser NOT LIKE 'backfill-%'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    // again: nothing is read twice
    let o = import(&all[..2]);
    assert!(
        o.status.success()
            && String::from_utf8_lossy(&o.stdout)
                .contains("0 imported, 0 without player files, 2 skipped, 0 failed"),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
}

/// The system prompt's notebook line names the note tools this session has, by their names.
#[test]
fn the_prompt_names_the_note_tools_the_player_has() {
    for (name, write, want) in [
        (
            "play_nb_free",
            "free",
            "read it with list_notes, or add to it with save_note.",
        ),
        ("play_nb_read", "off", "read it with list_notes."),
        ("play_nb_none", "", ""),
    ] {
        let (g, run) = new_run(name);
        let _stop = Stop(run.clone());
        let nb = g.join("nb.jsonl");
        let (base, seen) = mock(vec![call_reply(
            "c0",
            "step",
            r#"{"action":"hold right 1"}"#,
        )]);
        let mut a = vec!["--max-acts", "1"];
        if !write.is_empty() {
            a.extend(["--notebook", nb.to_str().unwrap(), "--memory-write", write]);
        }
        let out = play(&run, &g, &base, &a);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let req = seen.lock().unwrap()[0].clone();
        let system = content(&req["messages"][0]);
        assert_eq!(
            system
                .lines()
                .find(|l| l.contains("notebook"))
                .unwrap_or(""),
            if want.is_empty() {
                String::new()
            } else {
                format!("A notebook for this game persists across runs; {want}")
            },
            "{system}"
        );
        let tools: Vec<&str> = req["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect();
        for t in ["list_notes", "save_note"] {
            assert_eq!(system.contains(t), tools.contains(&t), "{t}: {tools:?}");
        }
    }
}

#[test]
fn max_acts_stops_the_loop() {
    let (g, run) = new_run("play_max_acts");
    let _stop = Stop(run.clone());
    let (base, seen) = mock(
        (0..6)
            .map(|i| {
                call_reply(
                    &format!("c{i}"),
                    "step",
                    &format!(r#"{{"action":"hold right {}"}}"#, i + 1),
                )
            })
            .collect(),
    );
    let out = play(&run, &g, &base, &["--max-acts", "2"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(seen.lock().unwrap().len(), 2);
    let cfg: Value = serde_json::from_str(
        &fs::read_to_string(Path::new(&run).join("play/config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cfg["segments"][0]["stop_reason"], "max_acts");
}

#[test]
fn tool_error_cap_stops_the_loop() {
    let (g, run) = new_run("play_tool_errors");
    let _stop = Stop(run.clone());
    let (base, seen) = mock(
        (0..6)
            .map(|i| call_reply(&format!("c{i}"), "nope", "{}"))
            .collect(),
    );
    let out = play(&run, &g, &base, &["--max-tool-errors", "3"]);
    assert!(out.status.success());
    assert_eq!(seen.lock().unwrap().len(), 3);
}

#[test]
fn openrouter_refuses_non_free_before_any_network() {
    let (g, run) = new_run("play_refuse");
    let out = pt(&[
        "play",
        "--run",
        &run,
        "--game",
        g.to_str().unwrap(),
        "--provider",
        "openrouter",
        "--model",
        "qwen/qwen3-coder",
    ]);
    assert!(!out.status.success());
    let e = String::from_utf8_lossy(&out.stderr);
    assert!(
        e.contains("not a `:free` model") && e.contains("--allow-paid"),
        "{e}"
    );
    let out = pt(&[
        "play",
        "--run",
        &run,
        "--game",
        g.to_str().unwrap(),
        "--provider",
        "openrouter",
        "--model",
        "qwen/qwen3-coder",
        "--allow-paid",
    ]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("--max-cost-usd"));
    for provider in ["gemini", "anthropic", "openai-responses", "nvidia"] {
        let out = pt(&[
            "play",
            "--run",
            &run,
            "--game",
            g.to_str().unwrap(),
            "--provider",
            provider,
            "--model",
            "m",
            "--max-cost-usd",
            "0.5",
        ]);
        assert!(!out.status.success(), "{provider}");
        let e = String::from_utf8_lossy(&out.stderr);
        assert!(
            e.contains("--max-cost-usd is not supported"),
            "{provider}: {e}"
        );
    }
}

#[test]
fn paid_openrouter_accepts_any_model_and_stops_on_unknown_cost() {
    let (g, run) = new_run("play_paid_any");
    let _stop = Stop(run.clone());
    let priced = |i: usize| {
        let mut r = call_reply(&format!("c{i}"), "step", r#"{"action":"hold right 2"}"#);
        r["usage"]["cost"] = json!(0.3);
        r
    };
    let (base, seen) = mock((0..5).map(priced).collect());
    let out = Std::new(BIN)
        .args([
            "play",
            "--run",
            &run,
            "--game",
            g.to_str().unwrap(),
            "--provider",
            "openrouter",
            "--base-url",
            &base,
            "--model",
            "qwen/qwen3-coder",
            "--allow-paid",
            "--max-cost-usd",
            "0.5",
            "--max-turns",
            "5",
        ])
        .env("OPENROUTER_API_KEY", "test-key")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(seen.lock().unwrap().len(), 2);
    let cfgj: Value = serde_json::from_str(
        &fs::read_to_string(Path::new(&run).join("play/config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cfgj["segments"][0]["stop_reason"], "max_cost");

    // When a paid model omits usage.cost, stop immediately instead of treating unknown cost as $0.
    let (g2, run2) = new_run("play_paid_unknown_cost");
    let _stop2 = Stop(run2.clone());
    let (base2, seen2) = mock(
        (0..5)
            .map(|i| call_reply(&format!("u{i}"), "step", r#"{"action":"hold right 2"}"#))
            .collect(),
    );
    let out2 = Std::new(BIN)
        .args([
            "play",
            "--run",
            &run2,
            "--game",
            g2.to_str().unwrap(),
            "--provider",
            "openrouter",
            "--base-url",
            &base2,
            "--model",
            "qwen/qwen3-coder",
            "--allow-paid",
            "--max-cost-usd",
            "0.5",
            "--max-turns",
            "5",
        ])
        .env("OPENROUTER_API_KEY", "test-key")
        .output()
        .unwrap();
    assert!(
        out2.status.success(),
        "{}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert_eq!(
        seen2.lock().unwrap().len(),
        1,
        "must stop after the first request with unknown cost"
    );
    let cfgj2: Value = serde_json::from_str(
        &fs::read_to_string(Path::new(&run2).join("play/config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cfgj2["segments"][0]["stop_reason"], "cost_unknown");
    assert_eq!(
        cfgj2["segments"][0]["totals"]["cost_unknown_requests"].as_u64(),
        Some(1)
    );
}

#[test]
fn gemini_without_key_exits_2() {
    let (g, run) = new_run("play_gemini");
    let out = Std::new(BIN)
        .args([
            "play",
            "--run",
            &run,
            "--game",
            g.to_str().unwrap(),
            "--provider",
            "gemini",
            "--model",
            "m",
        ])
        .env_remove("GEMINI_API_KEY")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("GEMINI_API_KEY is not set"));
}

/// `[data_policy]` `view` and `store` were settings until 2026-12-29. A config that still has them makes a run as any other, with the hash an
/// older build recorded for the same file, and says that they do nothing.
#[test]
fn an_old_config_with_view_and_store_still_works() {
    let old = "[store]\nwhy = true\n[data_policy.\"local/mock\"]\nview = false\nstore = false\n";
    let (g, run) = told_run("play_old_policy", old);
    let _stop = Stop(run.clone());
    let trace = fs::read_to_string(Path::new(&run).join("trace.jsonl")).unwrap();
    let header: Value = serde_json::from_str(trace.lines().next().unwrap()).unwrap();
    assert_eq!(
        header["config"]["sha256"],
        "59f1c9271e08aa5ea372b2fe2a78aca5f095ab2d587583aa03ac0706eafbfad5"
    );
    let (base, _) = mock(vec![
        call_reply("c1", "step", r#"{"action":"hold right 5","why":"MY-WHY"}"#),
        text_reply("MY-REPLY"),
    ]);
    let out = play(&run, &g, &base, &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let read = |n: &str| fs::read_to_string(Path::new(&run).join("play").join(n)).unwrap();
    assert!(read("transcript.jsonl").contains("MY-REPLY") && read("log.jsonl").contains("MY-WHY"));
    let (base, _) = mock(vec![text_reply("MY-ANSWER")]);
    let out = play(
        &run,
        &g,
        &base,
        &[
            "--ask",
            "--record",
            &format!("{run}/cycle/probe"),
            "--prompt",
            "Why?",
        ],
    );
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("MY-ANSWER"),
        "{out:?}"
    );
    let o = pt(&[
        "new",
        g.to_str().unwrap(),
        "--config",
        g.join("runs/cfg/run.toml").to_str().unwrap(),
    ]);
    assert!(
        o.status.success() && String::from_utf8_lossy(&o.stderr).contains("no longer settings"),
        "{o:?}"
    );
}

/// The run closes on the step that spends its budget: play stops on that step's closed envelope, it does not keep asking until the tool-error cap.
#[test]
fn a_budget_closed_run_stops_play_at_once() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("play_budget_closed");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("runs/cfg")).unwrap();
    let mock_adapter = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py");
    fs::write(
        dir.join("gruesight.toml"),
        format!(
            "adapter = [\"python3\", {:?}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n",
            mock_adapter.to_str().unwrap()
        ),
    )
    .unwrap();
    let cfg = dir.join("runs/cfg/run.toml");
    fs::write(&cfg, "[store]\nstep_budget = 1\nbudget_shown = \"start\"\nclaims_told = true\nnote_limit = 77\nturn_cap = 9\n").unwrap();
    let out = pt(&[
        "new",
        dir.to_str().unwrap(),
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
    let _stop = Stop(run.clone());
    let (base, seen) = mock(
        (0..6)
            .map(|i| {
                call_reply(
                    &format!("c{i}"),
                    "step",
                    &format!(r#"{{"action":"hold right {}"}}"#, i + 1),
                )
            })
            .collect(),
    );
    let out = play(&run, &dir, &base, &["--max-acts", "50"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        seen.lock().unwrap().len(),
        1,
        "one request: the first step spent the budget"
    );
    let cfgj: Value = serde_json::from_str(
        &fs::read_to_string(Path::new(&run).join("play/config.json")).unwrap(),
    )
    .unwrap();
    let s = &cfgj["segments"][0];
    assert_eq!(s["stop_reason"], "run_closed");
    // the mock reports no cost, so the request counts as cost-unknown
    assert_eq!(
        (
            s["totals"]["requests"].as_u64(),
            s["totals"]["cost_unknown_requests"].as_u64()
        ),
        (Some(1), Some(1))
    );
    // run-counts carries the run row's effective settings, after the existing keys
    let o = pt(&["run-counts", &run]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let j = String::from_utf8(o.stdout).unwrap();
    let v: Value = serde_json::from_str(&j).unwrap();
    assert_eq!(
        (
            v["budget_shown"].as_str(),
            v["claims_told"].as_bool(),
            v["note_limit"].as_u64(),
            v["turn_cap"].as_u64()
        ),
        (Some("start"), Some(true), Some(77), Some(9)),
        "{j}"
    );
    assert!(
        j.find("\"run_sha256\"").unwrap() < j.find("\"budget_shown\"").unwrap(),
        "new keys come last: {j}"
    );
}

/// The OpenRouter route end to end with no key and no network: `--base-url` points the model list and the chat at a local mock.
#[test]
fn openrouter_runs_against_a_local_mock() {
    let (g, run) = new_run("play_openrouter_mock");
    let _stop = Stop(run.clone());
    let with_cost = |mut v: Value| {
        v["usage"]["cost"] = json!(0);
        v
    };
    let (base, seen) = mock(vec![
        with_cost(call_reply("c1", "step", r#"{"action":"hold right 5"}"#)),
        with_cost(text_reply("done")),
    ]);
    let out = Std::new(BIN)
        .args([
            "play",
            "--run",
            &run,
            "--game",
            g.to_str().unwrap(),
            "--provider",
            "openrouter",
            "--base-url",
            &base,
        ])
        .env("OPENROUTER_API_KEY", "test-key")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(seen.lock().unwrap().len(), 2);
    let cfg: Value = serde_json::from_str(
        &fs::read_to_string(Path::new(&run).join("play/config.json")).unwrap(),
    )
    .unwrap();
    let s = &cfg["segments"][0];
    assert_eq!(
        (
            s["model_used"].as_str(),
            s["stop_reason"].as_str(),
            s["totals"]["cost_unknown_requests"].as_u64()
        ),
        (Some("mock/tool:free"), Some("model_done"), Some(0))
    );
}

/// A run whose config is `cfg` (the `[store]` text) and whose told lines come from `--told-file`.
fn told_run(name: &str, cfg: &str) -> (PathBuf, String) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("runs/cfg")).unwrap();
    let mock_adapter = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py");
    fs::write(
        dir.join("gruesight.toml"),
        format!(
            "adapter = [\"python3\", {:?}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n",
            mock_adapter.to_str().unwrap()
        ),
    )
    .unwrap();
    let (c, t) = (dir.join("runs/cfg/run.toml"), dir.join("runs/cfg/told.txt"));
    fs::write(&c, cfg).unwrap();
    fs::write(&t, "the hero jumps 5 units high\nthe wall is at 40\n").unwrap();
    let out = pt(&[
        "new",
        dir.to_str().unwrap(),
        "--config",
        c.to_str().unwrap(),
        "--facts",
        "told",
        "--told-file",
        t.to_str().unwrap(),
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
    (dir, run)
}

fn msgs_of(req: &Value) -> Vec<Value> {
    req["messages"].as_array().unwrap().clone()
}

/// `told_placement`: `help` (default) sends the told text only in help; `system` puts it in the system prompt; `every_turn` appends it to the last message of each request only.
#[test]
fn told_placement_decides_where_the_player_reads_the_told_text() {
    const TOLD: &str = "the wall is at 40";
    let script = || {
        vec![
            call_reply("c1", "step", r#"{"action":"hold right 5"}"#),
            call_reply("c2", "step", r#"{"action":"hold right 5"}"#),
            text_reply("done"),
        ]
    };
    let sent = |placement: Option<&str>| {
        let cfg = placement.map_or(String::new(), |p| {
            format!("[store]\ntold_placement = \"{p}\"\n")
        });
        let (g, run) = told_run(
            &format!("play_told_{}", placement.unwrap_or("default")),
            &cfg,
        );
        let _stop = Stop(run.clone());
        let (base, seen) = mock(script());
        let out = play(&run, &g, &base, &[]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let cfgj: Value = serde_json::from_str(
            &fs::read_to_string(Path::new(&run).join("play/config.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            cfgj["segments"][0]["told_placement"],
            placement.unwrap_or("help")
        );
        let log = fs::read_to_string(Path::new(&run).join("play/log.jsonl")).unwrap();
        let tr = fs::read_to_string(Path::new(&run).join("play/transcript.jsonl")).unwrap();
        let surf = fs::read_to_string(Path::new(&run).join("cycle/surface.json")).unwrap();
        let seen = seen.lock().unwrap().clone();
        (seen, log, tr, surf)
    };
    let in_msgs = |req: &Value| msgs_of(req).iter().map(content).collect::<Vec<_>>();

    let (seen, log, tr, _) = sent(None);
    assert!(
        seen.iter()
            .all(|r| in_msgs(r).iter().all(|c| !c.contains(TOLD))),
        "default: no told text before a help call"
    );
    assert!(!log.contains("told_shown") && !tr.contains(TOLD));

    let (seen, _, tr, surf) = sent(Some("system"));
    let sys = |r: &Value| content(&msgs_of(r)[0]);
    assert!(
        seen.iter().all(|r| sys(r).ends_with(
            &format!("\n\n{TOLD}").replace("\n\n", "\n\nthe hero jumps 5 units high\n")
        )),
        "{}",
        sys(&seen[0])
    );
    assert!(
        surf.contains(TOLD),
        "surface.json records the system prompt with the told text"
    );
    assert!(tr.contains(TOLD), "the transcript's system message has it");

    let (seen, log, tr, _) = sent(Some("every_turn"));
    assert_eq!(seen.len(), 3);
    for r in &seen {
        let m = in_msgs(r);
        assert!(
            m.last()
                .unwrap()
                .ends_with(&format!("\n\nthe hero jumps 5 units high\n{TOLD}")),
            "{m:?}"
        );
        assert_eq!(
            m.iter().filter(|c| c.contains(TOLD)).count(),
            1,
            "only the last message of a request carries it"
        );
    }
    assert!(!tr.contains(TOLD), "never in the transcript");
    assert_eq!(
        log.lines()
            .filter(|l| l.contains("\"told_shown\":true"))
            .count(),
        3
    );
}

/// `why = true`: the step schema and the system prompt ask for it; log.jsonl and the transcript keep it; the history sent back and the tool never see it.
#[test]
fn why_is_logged_and_never_fed_back() {
    let (g, run) = told_run("play_why", "[store]\nwhy = true\n");
    let _stop = Stop(run.clone());
    let (base, seen) = mock(vec![
        call_reply(
            "c1",
            "step",
            r#"{"action":"hold right 5","why":"reach the coin"}"#,
        ),
        call_reply("c2", "step", r#"{"action":"hold right 5","why":null}"#),
        call_reply("c3", "step", r#"{"action":"hold right 5"}"#),
        text_reply("done"),
    ]);
    let out = play(&run, &g, &base, &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 4);
    let step = &seen[0]["tools"][0]["function"];
    assert_eq!(step["parameters"]["properties"]["why"]["type"], "string");
    assert_eq!(
        step["parameters"]["required"],
        json!(["action"]),
        "a step without its reason is allowed"
    );
    assert!(content(&msgs_of(&seen[0])[0]).contains("`why` field"));
    // no request carries a why in a call it sends back
    for r in seen.iter() {
        for m in msgs_of(r).iter().filter(|m| m["role"] == "assistant") {
            for c in m["tool_calls"].as_array().unwrap() {
                assert!(
                    !c["function"]["arguments"].as_str().unwrap().contains("why"),
                    "{c}"
                );
            }
        }
    }
    let p = Path::new(&run).join("play");
    let log: Vec<Value> = fs::read_to_string(p.join("log.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(log[0]["calls"][0]["why"], "reach the coin");
    assert!(
        log[1]["calls"][0].get("why").is_none() && log[2]["calls"][0].get("why").is_none(),
        "a missing or null why is not an error"
    );
    assert!(log.iter().all(|e| {
        e["calls"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["is_error"] == false)
    }));
    assert!(
        fs::read_to_string(p.join("transcript.jsonl"))
            .unwrap()
            .contains("reach the coin"),
        "the transcript keeps it"
    );
    let cfg: Value =
        serde_json::from_str(&fs::read_to_string(p.join("config.json")).unwrap()).unwrap();
    assert_eq!(cfg["segments"][0]["why"], true);
}

/// All four settings together against the mock game: the told text ends every request, the player's `why` is logged and never sent back,
/// and a request holds at most `history_steps` rounds.
#[test]
fn told_every_turn_why_and_history_steps_together() {
    const TOLD: &str = "the wall is at 40";
    let (g, run) = told_run(
        "play_all_four",
        "[store]\ntold_placement = \"every_turn\"\nwhy = true\nhistory_steps = 2\n",
    );
    let _stop = Stop(run.clone());
    let mut script: Vec<Value> = (1..=5)
        .map(|i| {
            call_reply(
                &format!("c{i}"),
                "step",
                &format!(r#"{{"action":"hold right {i}","why":"because{i}"}}"#),
            )
        })
        .collect();
    script.push(text_reply("done"));
    let (base, seen) = mock(script);
    let out = play(&run, &g, &base, &["--max-acts", "9"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 6);
    for (n, r) in seen.iter().enumerate() {
        let m = msgs_of(r);
        let rounds = m.iter().filter(|x| x["role"] == "assistant").count();
        assert_eq!(rounds, n.min(2), "request {n}");
        assert_eq!(
            (m[0]["role"].as_str(), m[1]["role"].as_str()),
            (Some("system"), Some("user"))
        );
        assert!(content(m.last().unwrap()).ends_with(TOLD), "request {n}");
        assert_eq!(m.iter().filter(|x| content(x).contains(TOLD)).count(), 1);
        assert!(
            !r.to_string().contains("because"),
            "why is never sent back (request {n})"
        );
        // every tool result follows its call
        let mut ids = vec![];
        for x in &m {
            if x["role"] == "assistant" {
                ids.extend(
                    x["tool_calls"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|c| c["id"].as_str().unwrap().to_string()),
                );
            } else if x["role"] == "tool" {
                assert!(
                    ids.contains(&x["tool_call_id"].as_str().unwrap().to_string()),
                    "orphaned result in request {n}"
                );
            }
        }
    }
    // the last request carries rounds 4 and 5, not 1 to 3
    let last = msgs_of(&seen[5]);
    let all = last.iter().map(|m| m.to_string()).collect::<String>();
    assert!(
        all.contains("hold right 4")
            && all.contains("hold right 5")
            && !all.contains("hold right 3")
    );
    let p = Path::new(&run).join("play");
    let log: Vec<Value> = fs::read_to_string(p.join("log.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(log[4]["calls"][0]["why"], "because5");
    assert_eq!(log[0]["told_shown"], true);
    assert_eq!(
        log[4]["messages_sent"],
        2 + 2 * 2,
        "system, user and 2 rounds of call and result"
    );
    let tr = fs::read_to_string(p.join("transcript.jsonl")).unwrap();
    assert!(
        tr.contains("because1") && tr.contains("hold right 1") && !tr.contains(TOLD),
        "the transcript keeps the whole history and the whys, and not the told text"
    );
    let cfg: Value =
        serde_json::from_str(&fs::read_to_string(p.join("config.json")).unwrap()).unwrap();
    let s = &cfg["segments"][0];
    assert_eq!(
        (
            s["told_placement"].as_str(),
            s["why"].as_bool(),
            s["history_steps"].as_u64()
        ),
        (Some("every_turn"), Some(true), Some(2))
    );
    assert!(pt(&["replay", &run]).status.success());
}

fn end_reason(run: &str) -> Option<String> {
    let log = fs::read_to_string(Path::new(run).join("trace.jsonl")).unwrap();
    log.lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find_map(|v| {
            (v["kind"] == "run_end").then(|| v["data"]["reason"].as_str().unwrap().to_string())
        })
}

/// `resume-prompt` is the tool loop's rule for an outside player: while a daemon holds the run it says what is left, on by default, and closes the
/// run `player_stuck` when no step followed `max_resumes` reminders in a row. A budget the player is not told of stays untold.
#[test]
fn resume_prompt_keeps_a_player_going_until_the_run_ends() {
    let ask = |run: &str, hook: &[&str]| {
        let o = Std::new(BIN)
            .args(["resume-prompt", run])
            .args(hook)
            .env("GRUESIGHT_ROLE", "player")
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    };
    let (g, run) = told_run(
        "remind_steps",
        "[store]\nstep_budget = 3\nbudget_shown = \"start\"\nmax_resumes = 2\n",
    );
    let _stop = Stop(run.clone());
    assert!(
        pt(&["daemon", "start", &run, "--game", g.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(
        ask(&run, &[]),
        "Use the step tool for every action.\n",
        "no step taken yet"
    );
    let act = |run: &str| assert!(pt(&["act", run, "wait 1"]).status.success());
    act(&run);
    for _ in 0..2 {
        assert_eq!(
            ask(&run, &[]),
            "The run continues: 2 steps left. Keep playing.\n"
        );
    }
    act(&run); // it played, so the count starts again
    assert_eq!(
        ask(&run, &["--hook"]),
        "{\"decision\":\"block\",\"reason\":\"The run continues: 1 steps left. Keep playing.\"}\n"
    );
    act(&run);
    assert_eq!(
        (ask(&run, &["--hook"]).as_str(), end_reason(&run).as_deref()),
        ("", Some("step_budget"))
    );

    let (g, run) = told_run(
        "remind_stuck",
        "[store]\ngoal = \"coin\"\nstep_budget = 9\nmax_resumes = 1\n",
    );
    let _stop = Stop(run.clone());
    assert!(
        pt(&["daemon", "start", &run, "--game", g.to_str().unwrap()])
            .status
            .success()
    );
    act(&run);
    assert_eq!(
        ask(&run, &[]),
        "The run continues: the goal is not reached yet. Keep playing.\n",
        "the budget is hidden"
    );
    assert_eq!(
        (ask(&run, &[]).as_str(), end_reason(&run).as_deref()),
        ("", Some("player_stuck"))
    );

    for (name, cfg) in [
        (
            "remind_off",
            "[store]\nstep_budget = 9\ncontinue_until_budget = false\n",
        ),
        ("remind_no_end", "[store]\nnote_limit = 100\n"),
    ] {
        let (_, run) = told_run(name, cfg);
        assert_eq!(
            (ask(&run, &[]).as_str(), end_reason(&run)),
            ("", None),
            "{name}"
        );
    }
}

/// The built-in player follows the same rule: reminded after each reply without a tool call, stuck when it only talks.
#[test]
fn a_player_that_only_talks_is_reminded_and_then_stuck() {
    let (g, run) = told_run("play_stuck", "[store]\ngoal = \"coin\"\nmax_resumes = 2\n");
    let _stop = Stop(run.clone());
    let (base, seen) = mock(vec![
        text_reply("Hello."),
        call_reply("c1", "step", r#"{"action":"wait 1"}"#),
        text_reply("I am done."),
    ]);
    let out = play(&run, &g, &base, &[]);
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("stop: player_stuck"),
        "{out:?}"
    );
    let last = seen.lock().unwrap().last().unwrap().clone();
    let users: Vec<String> = last["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user")
        .skip(1)
        .map(content)
        .collect();
    let go_on = "The run continues: the goal is not reached yet. Keep playing.";
    assert_eq!(users, ["Use the step tool for every action.", go_on, go_on]);
    assert_eq!(end_reason(&run).as_deref(), Some("player_stuck"));
    assert!(pt(&["replay", &run]).status.success());
}

/// A note method's and a probe's calls after the run: the player's own session goes on with the note tools, a fresh question knows nothing of it, and neither ends or changes the play's record.
#[test]
fn after_the_run_the_session_goes_on_or_a_fresh_question_is_asked() {
    let (g, run) = told_run(
        "play_after",
        "preset = \"learn\"\n[store]\nstep_budget = 1\nwhy = true\n",
    );
    let _stop = Stop(run.clone());
    let two = |t: &str, calls: Value| json!({"model": "mock-reported", "choices": [{"finish_reason": "tool_calls", "message": {"role": "assistant", "content": t, "tool_calls": calls}}], "usage": {"prompt_tokens": 10, "completion_tokens": 2}});
    let c = |id: &str, name: &str, args: &str| json!({"id": id, "type": "function", "function": {"name": name, "arguments": args}});
    let step = r#"{"action":"hold right 5","why":"SECRET WHY"}"#;
    let (base, played) = mock(vec![two(
        "I try.",
        json!([
            c("c0", "step", "{bad json"),
            c("c1", "step", step),
            c("c2", "step", step)
        ]),
    )]);
    let out = play(&run, &g, &base, &[]);
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("stop: run_closed"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let read = |p: &str| fs::read_to_string(Path::new(&run).join(p)).unwrap();
    let segs = |p: &str| {
        serde_json::from_str::<Value>(&read(p)).unwrap()["segments"]
            .as_array()
            .unwrap()
            .clone()
    };
    let (sid, play_log) = (
        segs("play/config.json")[0]["session_id"]
            .as_str()
            .unwrap()
            .to_string(),
        read("play/transcript.jsonl"),
    );
    assert_eq!(sid, format!("tool-loop-{}", read("run.id").trim()));

    let (note, probe) = (format!("{run}/cycle/note"), format!("{run}/cycle/probe"));
    let nb = Path::new(&run).parent().unwrap().join("notebook.jsonl"); // the run's settings fix the notebook
    let reflect = ["--resume", &sid, "--record", &note, "--role", "reflect"];
    // a fresh question first, into the same folder: the resume after it must not hold it
    let (base, seen) = mock(vec![text_reply("42")]);
    let out = play(
        &run,
        &g,
        &base,
        &["--ask", "--record", &note, "--prompt", "Aside?"],
    );
    assert_eq!(
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).trim()
        ),
        (true, "42"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ask = seen.lock().unwrap()[0].clone();
    assert!(
        msgs_of(&ask).len() == 1
            && content(&ask["messages"][0]) == "Aside?"
            && ask
                .get("tools")
                .is_none_or(|t| t.as_array().unwrap().is_empty()),
        "{ask}"
    );

    let (base, seen) = mock(vec![
        two(
            "This.",
            json!([c("n1", "save_note", r#"{"text":"jump before the edge"}"#)]),
        ),
        text_reply("Done."),
    ]);
    let mut a = reflect.to_vec();
    a.extend(["--prompt", "What did you learn?"]);
    let out = play(&run, &g, &base, &a);
    assert!(
        out.status.success()
            && String::from_utf8_lossy(&out.stdout).contains("2 requests")
            && String::from_utf8_lossy(&out.stdout).contains("stop: model_done"),
        "{out:?}"
    );
    let seen = seen.lock().unwrap();
    let (m, before) = (msgs_of(&seen[0]), msgs_of(&played.lock().unwrap()[0]));
    assert_eq!(
        m[..2],
        before[..2],
        "what the player was told goes back unchanged"
    );
    assert_eq!(
        m.iter()
            .map(|x| x["role"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "system",
            "user",
            "assistant",
            "tool",
            "tool",
            "tool",
            "user"
        ]
    );
    assert_eq!(m[2]["tool_calls"].as_array().unwrap().len(), 3);
    let sent = seen[0].to_string();
    assert!(
        !sent.contains("SECRET WHY")
            && !sent.contains("Aside?")
            && content(&m[5]) == "nothing ran: the session is over"
            && content(&m[6]) == "What did you learn?",
        "{sent}"
    );
    let mut tools: Vec<&str> = seen[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    tools.sort_unstable();
    assert_eq!(tools, ["list_notes", "replace_note", "save_note"]);
    assert!(
        fs::read_to_string(&nb).is_ok_and(|t| t.contains("jump before the edge")),
        "the note is in the notebook"
    );
    assert_eq!(
        (
            read("play/transcript.jsonl"),
            segs("play/config.json").len()
        ),
        (play_log, 1),
        "the play's own record stays as it was"
    );
    assert_eq!(
        segs("cycle/note/config.json")
            .iter()
            .map(|s| (s["fresh"] == true, s["session_id"] == *sid))
            .collect::<Vec<_>>(),
        [(true, false), (false, true)]
    );

    // a probe goes on from where the note method's call ended
    let (base, seen) = mock(vec![]);
    let out = play(
        &run,
        &g,
        &base,
        &[
            "--resume", &sid, "--record", &probe, "--role", "reflect", "--prompt", "And now?",
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let m = msgs_of(&seen.lock().unwrap()[0]);
    assert_eq!(
        m[6..]
            .iter()
            .map(|x| x["role"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["user", "assistant", "tool", "assistant", "user"]
    );
    assert_eq!(
        (content(&m[7]), content(&m[9]), content(&m[10])),
        ("This.".into(), "Done.".into(), "And now?".into())
    );

    // what cannot be continued is refused before a request
    let (base, seen) = mock(vec![]);
    let refused = |args: &[&str], why: &str| {
        let out = play(&run, &g, &base, args);
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(!out.status.success() && err.contains(why), "{why}: {err}");
    };
    refused(
        &[
            "--resume",
            "tool-loop-other",
            "--record",
            &note,
            "--prompt",
            "x",
        ],
        "is not this run's session",
    );
    refused(&["--resume", &sid, "--prompt", "x"], "--record");
    refused(&["--record", &note], "--record is for");
    fs::write(
        Path::new(&run).join("play/transcript.jsonl"),
        play_text_without_replies(&read("play/transcript.jsonl")),
    )
    .unwrap();
    refused(
        &["--resume", &sid, "--record", &note, "--prompt", "x"],
        "were the replies not kept?",
    );
    assert!(seen.lock().unwrap().is_empty());
}

/// A transcript without the model's replies: runs made until 2026-12-29 could be told not to keep them.
fn play_text_without_replies(t: &str) -> String {
    t.lines()
        .filter(|l| serde_json::from_str::<Value>(l).unwrap()["role"] != "assistant")
        .map(|l| format!("{l}\n"))
        .collect()
}

/// `sees = "picture"`: the player gets the game's own screen after each look and step, and none of the adapter's words; the ticks, the
/// recorded transcript and `history_steps` work as for text. Another front end, which could not send the picture, refuses the run.
#[test]
fn a_picture_run_shows_the_screen_and_not_the_text() {
    let (g, _) = new_run("play_picture");
    let render = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_renderer.py");
    let toml = fs::read_to_string(g.join("gruesight.toml")).unwrap();
    fs::write(
        g.join("gruesight.toml"),
        format!(
            "{toml}\n[renderer]\nframes = [\"python3\", {:?}, \"--frames\"]\n",
            render.to_str().unwrap()
        ),
    )
    .unwrap();
    fs::write(
        g.join("cfg.toml"),
        "[store]\nsees = \"picture\"\nhistory_steps = 1\n",
    )
    .unwrap();
    fs::write(g.join(".gitignore"), "runs/\n").unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "."],
        &["commit", "-q", "-m", "init"],
    ] {
        let git = Std::new("git")
            .arg("-C")
            .arg(&g)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@localhost",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            git.status.success(),
            "{}",
            String::from_utf8_lossy(&git.stderr)
        );
    }
    let out = pt(&[
        "new",
        g.to_str().unwrap(),
        "--seed",
        "3",
        "--config",
        g.join("cfg.toml").to_str().unwrap(),
    ]);
    let run = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .strip_prefix("run ")
        .unwrap()
        .to_string();
    let _stop = Stop(run.clone());
    // the pictures come from what the run recorded, not from a gruesight.toml changed since
    fs::write(
        g.join("gruesight.toml"),
        format!("{toml}\n[renderer]\nframes = [\"false\"]\n"),
    )
    .unwrap();
    let (base, seen) = mock(vec![
        call_reply("c1", "look", "{}"),
        call_reply("c2", "step", r#"{"action":"hold right 5"}"#),
        text_reply("ok"),
    ]);
    let out = play(&run, &g, &base, &["--reasoning", "none"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let seen = seen.lock().unwrap();
    assert_eq!(seen[0]["reasoning_effort"], "none");
    let pictures = |r: &Value| {
        r["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["content"].as_array())
            .flatten()
            .filter_map(|p| p["image_url"]["url"].as_str().map(String::from))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        seen.iter().map(|r| pictures(r).len()).collect::<Vec<_>>(),
        [0, 1, 1],
        "{seen:?}"
    );
    let (a, b) = (pictures(&seen[1]).remove(0), pictures(&seen[2]).remove(0));
    assert!(
        a.starts_with("data:image/png;base64,") && a != b,
        "each step shows its own picture"
    );
    let told = tool_texts(&seen[2]).join("\n");
    assert!(
        told.contains("tick 5") && told.contains("is the picture that follows"),
        "{told}"
    );
    let words =
        String::from_utf8(pt(&["new", g.to_str().unwrap(), "--allow-dirty"]).stdout).unwrap();
    let words = words.lines().rfind(|l| l.len() > 10).unwrap();
    assert!(
        !seen
            .iter()
            .any(|r| r["messages"].to_string().contains(words)),
        "the adapter's text reached the player: {words}"
    );
    let tr = fs::read_to_string(Path::new(&run).join("play/transcript.jsonl")).unwrap();
    assert!(
        tr.contains(r#""role":"picture""#) && tr.contains(r#""file":"private/frames/5.png""#),
        "{tr}"
    );

    let out = pt(&["mcp", "--run", &run, "--game", g.to_str().unwrap()]);
    assert!(
        !out.status.success()
            && String::from_utf8_lossy(&out.stderr).contains("only `gruesight play`")
    );
}

/// `--stop-on`: the play ends with the step that brought the event, and a kind the game does not have is refused before any request.
#[test]
fn stop_on_an_event_ends_the_play() {
    let (g, run) = new_run("play_stop_on");
    let _stop = Stop(run.clone());
    let kinds: Vec<String> = serde_json::from_str::<Value>(
        fs::read_to_string(Path::new(&run).join("trace.jsonl"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap()["event_kinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["kind"].as_str().unwrap().to_string())
        .collect();
    let step = |i: usize| call_reply(&format!("c{i}"), "step", r#"{"action":"hold right 60"}"#);
    let (base, seen) = mock((0..6).map(step).collect());
    let out = play(&run, &g, &base, &["--stop-on", "nonsense"]);
    assert!(
        !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("no event kind"),
        "{kinds:?}"
    );
    assert!(seen.lock().unwrap().is_empty());
    let args: Vec<&str> = kinds
        .iter()
        .flat_map(|k| ["--stop-on", k.as_str()])
        .collect();
    let out = play(&run, &g, &base, &args);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("stop: event"),
        "{stdout} {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn openai_chat_and_nvidia_work_with_custom_api_key_env_and_reject_raw_keys() {
    let (g, run) = new_run("play_nvidia_missing_key");
    let _stop = Stop(run.clone());
    let out = Std::new(BIN)
        .args([
            "play",
            "--run",
            &run,
            "--game",
            g.to_str().unwrap(),
            "--provider",
            "nvidia",
            "--model",
            "meta/llama-3.3-70b-instruct",
        ])
        .env_remove("NVIDIA_API_KEY")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("NVIDIA_API_KEY") && err.contains("--api-key-env"),
        "{err}"
    );

    // Raw keys (including mixed-case underscore keys like gsk_... / hf_...) are refused without echoing the value.
    for bad in ["sk-proj-secret", "gsk_FAKEfake123", "hf_abcXYZ123"] {
        let out = pt(&[
            "play",
            "--run",
            &run,
            "--game",
            g.to_str().unwrap(),
            "--provider",
            "openai-chat",
            "--api-key-env",
            bad,
            "--model",
            "deepseek-chat",
        ]);
        assert!(!out.status.success(), "{bad}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("--api-key-env") && !err.contains(bad),
            "must refuse without echoing {bad}: {err}"
        );
    }

    // --base-url on openai-chat or nvidia requires --api-key-env so the default key cannot leak to another host.
    for provider in ["openai-chat", "nvidia"] {
        let out = Std::new(BIN)
            .args([
                "play",
                "--run",
                &run,
                "--game",
                g.to_str().unwrap(),
                "--provider",
                provider,
                "--base-url",
                "http://127.0.0.1:9/v1",
                "--model",
                "m",
            ])
            .env("OPENAI_API_KEY", "sk-leak-check")
            .env("NVIDIA_API_KEY", "nv-leak-check")
            .output()
            .unwrap();
        assert!(!out.status.success(), "{provider}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("requires --api-key-env"), "{provider}: {err}");
    }

    // Pointing local or openai-chat at openrouter.ai is refused so the OpenRouter paid guard cannot be bypassed.
    for provider in ["local", "openai-chat"] {
        let out = Std::new(BIN)
            .args([
                "play",
                "--run",
                &run,
                "--game",
                g.to_str().unwrap(),
                "--provider",
                provider,
                "--base-url",
                "https://openrouter.ai/api/v1",
                "--api-key-env",
                "OPENROUTER_API_KEY",
                "--model",
                "qwen/qwen3-coder",
            ])
            .env("OPENROUTER_API_KEY", "test-key")
            .output()
            .unwrap();
        assert!(!out.status.success(), "{provider}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("use --provider openrouter"),
            "{provider}: {err}"
        );
    }

    // NVIDIA preset works with NVIDIA_API_KEY, --base-url, and explicit --api-key-env.
    let (base, seen) = mock(vec![
        call_reply("c1", "step", r#"{"action":"hold right 2"}"#),
        text_reply("done"),
    ]);
    let out = Std::new(BIN)
        .args([
            "play",
            "--run",
            &run,
            "--game",
            g.to_str().unwrap(),
            "--provider",
            "nvidia",
            "--base-url",
            &base,
            "--api-key-env",
            "NVIDIA_API_KEY",
            "--model",
            "meta/llama-3.3-70b-instruct",
        ])
        .env("NVIDIA_API_KEY", "nv-test-key")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(seen.lock().unwrap().len(), 2);

    // Generic openai-chat works with custom --api-key-env and --reasoning.
    let (g2, run2) = new_run("play_openai_chat");
    let _stop2 = Stop(run2.clone());
    let (base2, seen2) = mock(vec![
        call_reply("c1", "step", r#"{"action":"hold right 2"}"#),
        text_reply("done"),
    ]);
    let out2 = Std::new(BIN)
        .args([
            "play",
            "--run",
            &run2,
            "--game",
            g2.to_str().unwrap(),
            "--provider",
            "openai-chat",
            "--base-url",
            &base2,
            "--api-key-env",
            "DEEPSEEK_API_KEY",
            "--model",
            "deepseek-chat",
            "--reasoning",
            "low",
        ])
        .env("DEEPSEEK_API_KEY", "ds-test-key")
        .output()
        .unwrap();
    assert!(
        out2.status.success(),
        "{}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert_eq!(seen2.lock().unwrap()[0]["reasoning_effort"], "low");
    let cfgj: Value = serde_json::from_str(
        &fs::read_to_string(Path::new(&run2).join("play/config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cfgj["segments"][0]["provider"], "openai-chat");
    assert_eq!(cfgj["segments"][0]["api_key_env"], "DEEPSEEK_API_KEY");
}

#[test]
fn max_tokens_stops_play_on_any_provider() {
    let (g, run) = new_run("play_max_tokens");
    let _stop = Stop(run.clone());
    // Each call_reply reports 10 input + 2 output = 12 tokens; 2 requests = 24 > 20.
    let (base, seen) = mock(
        (0..5)
            .map(|i| call_reply(&format!("t{i}"), "step", r#"{"action":"hold right 2"}"#))
            .collect(),
    );
    let out = play(&run, &g, &base, &["--max-tokens", "20", "--max-turns", "5"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(seen.lock().unwrap().len(), 2);
    let cfgj: Value = serde_json::from_str(
        &fs::read_to_string(Path::new(&run).join("play/config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cfgj["segments"][0]["stop_reason"], "max_tokens");
    assert_eq!(cfgj["segments"][0]["max_tokens"], 20);

    // When a response omits token usage under --max-tokens, fail closed with tokens_unknown.
    let (g2, run2) = new_run("play_max_tokens_unknown");
    let _stop2 = Stop(run2.clone());
    let no_usage = |i: usize| {
        json!({"model": "mock-reported", "choices": [{"finish_reason": "tool_calls", "message": {"role": "assistant", "content": null,
            "tool_calls": [{"id": format!("nu{i}"), "type": "function", "function": {"name": "step", "arguments": r#"{"action":"hold right 2"}"#}}]}}]})
    };
    let (base2, seen2) = mock((0..4).map(no_usage).collect());
    let out2 = play(
        &run2,
        &g2,
        &base2,
        &["--max-tokens", "20", "--max-turns", "4"],
    );
    assert!(
        out2.status.success(),
        "{}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert_eq!(seen2.lock().unwrap().len(), 1);
    let cfgj2: Value = serde_json::from_str(
        &fs::read_to_string(Path::new(&run2).join("play/config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cfgj2["segments"][0]["stop_reason"], "tokens_unknown");
    assert_eq!(
        cfgj2["segments"][0]["totals"]["token_unknown_requests"].as_u64(),
        Some(1)
    );
}

#[test]
fn openai_chat_max_cost_usd_uses_provider_body_cost_or_fails_closed() {
    let (g, run) = new_run("play_openai_chat_cost_unknown");
    let _stop = Stop(run.clone());

    // openai-chat with --max-cost-usd fails closed on cost_unknown when the server omits usage.cost.
    let (base_u, seen_u) = mock(
        (0..4)
            .map(|i| call_reply(&format!("u{i}"), "step", r#"{"action":"hold right 2"}"#))
            .collect(),
    );
    let out_u = Std::new(BIN)
        .args([
            "play",
            "--run",
            &run,
            "--game",
            g.to_str().unwrap(),
            "--provider",
            "openai-chat",
            "--base-url",
            &base_u,
            "--api-key-env",
            "DEEPSEEK_API_KEY",
            "--model",
            "deepseek-chat",
            "--max-cost-usd",
            "0.5",
            "--max-turns",
            "4",
        ])
        .env("DEEPSEEK_API_KEY", "test-key")
        .output()
        .unwrap();
    assert!(
        out_u.status.success(),
        "{}",
        String::from_utf8_lossy(&out_u.stderr)
    );
    assert_eq!(seen_u.lock().unwrap().len(), 1);
    let cfg_u: Value = serde_json::from_str(
        &fs::read_to_string(Path::new(&run).join("play/config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cfg_u["segments"][0]["stop_reason"], "cost_unknown");

    // openai-chat with a proxy returning usage.cost in the JSON body enforces max_cost.
    let (g2, run2) = new_run("play_proxy_body_cost");
    let _stop2 = Stop(run2.clone());
    let priced = |i: usize| {
        let mut r = call_reply(&format!("p{i}"), "step", r#"{"action":"hold right 2"}"#);
        r["usage"]["cost"] = json!(0.3);
        r
    };
    let (base_p, seen_p) = mock((0..4).map(priced).collect());
    let out_p = Std::new(BIN)
        .args([
            "play",
            "--run",
            &run2,
            "--game",
            g2.to_str().unwrap(),
            "--provider",
            "openai-chat",
            "--base-url",
            &base_p,
            "--api-key-env",
            "PROXY_API_KEY",
            "--model",
            "bedrock/claude",
            "--max-cost-usd",
            "0.5",
            "--max-turns",
            "4",
        ])
        .env("PROXY_API_KEY", "test-key")
        .output()
        .unwrap();
    assert!(
        out_p.status.success(),
        "{}",
        String::from_utf8_lossy(&out_p.stderr)
    );
    assert_eq!(seen_p.lock().unwrap().len(), 2);
    let cfg_p: Value = serde_json::from_str(
        &fs::read_to_string(Path::new(&run2).join("play/config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cfg_p["segments"][0]["stop_reason"], "max_cost");
}

#[test]
fn allow_unknown_cost_keeps_the_dollar_cap_on_what_is_reported() {
    // (reported cost per reply, requests made, stop reason)
    for (name, cost, requests, stop) in [
        ("play_unknown_cost_allowed", None, 3, "max_tokens"),
        ("play_unknown_cost_reported", Some(0.3), 2, "max_cost"),
    ] {
        let (g, run) = new_run(name);
        let _stop = Stop(run.clone());
        let (base, seen) = mock(
            (0..4)
                .map(|i| {
                    let mut r =
                        call_reply(&format!("c{i}"), "step", r#"{"action":"hold right 2"}"#);
                    let mut usage =
                        serde_json::json!({"prompt_tokens": 10, "completion_tokens": 2});
                    if let Some(c) = cost {
                        usage["cost"] = c.into();
                    }
                    r["usage"] = usage;
                    r
                })
                .collect(),
        );
        let out = Std::new(BIN)
            .args(["play", "--run", &run, "--game", g.to_str().unwrap()])
            .args(["--provider", "openai-chat", "--base-url", &base])
            .args([
                "--api-key-env",
                "DEEPSEEK_API_KEY",
                "--model",
                "deepseek-chat",
            ])
            .args([
                "--max-cost-usd",
                "0.5",
                "--max-tokens",
                "30",
                "--allow-unknown-cost",
            ])
            .env("DEEPSEEK_API_KEY", "test-key")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(seen.lock().unwrap().len(), requests, "{name}");
        let cfg: Value = serde_json::from_str(
            &fs::read_to_string(Path::new(&run).join("play/config.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(cfg["segments"][0]["stop_reason"], stop, "{name}");
    }
}

#[test]
fn allow_unknown_cost_is_refused_before_any_request_unless_tokens_cap_an_openai_chat_play() {
    let (g, run) = new_run("play_unknown_cost_refused");
    let _stop = Stop(run.clone());
    let (base, seen) = mock(vec![]);
    let only = "--allow-unknown-cost is for --provider openai-chat";
    let cases: [(&str, &[&str], &str); 3] = [
        ("openai-chat", &[], "--max-tokens"),
        ("openai-chat", &["--max-tokens", "0"], only),
        ("local", &["--max-tokens", "30"], only),
    ];
    for (provider, cap, why) in cases {
        let out = Std::new(BIN)
            .args(["play", "--run", &run, "--game", g.to_str().unwrap()])
            .args(["--provider", provider, "--base-url", &base])
            .args(["--api-key-env", "DEEPSEEK_API_KEY", "--model", "m"])
            .arg("--allow-unknown-cost")
            .args(cap)
            .env("DEEPSEEK_API_KEY", "test-key")
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains(why),
            "{provider} {cap:?}: {err}"
        );
    }
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn play_records_who_played_and_how_it_ended() {
    let (dir, run) = new_run("play_record");
    let _stop = Stop(run.clone());
    let (base, _) = mock(vec![
        call_reply("c1", "step", r#"{"action":"dance"}"#),
        call_reply("c2", "step", r#"{"action":"hold right 5"}"#),
    ]);
    let out = play(&run, &dir, &base, &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let id = fs::read_to_string(Path::new(&run).join("run.id")).unwrap();
    let c =
        rusqlite::Connection::open(Path::new(&run).parent().unwrap().join("gruesight.db")).unwrap();
    let one = |sql: &str| -> String { c.query_row(sql, [id.trim()], |r| r.get(0)).unwrap() };
    let identity: Value = serde_json::from_str(&one(
        "SELECT identity_json FROM player_sessions WHERE run_id = ?1",
    ))
    .unwrap();
    assert_eq!(identity["kind"], "model");
    assert_eq!(identity["model"]["provider"], "local");
    assert_eq!(identity["model"]["server"], "127.0.0.1");
    for slot in ["system", "user", "tools", "help"] {
        let sha = identity["prompts"][slot]
            .as_str()
            .unwrap_or_else(|| panic!("no {slot}"));
        let kept: i64 = c
            .query_row("SELECT count(*) FROM texts WHERE sha256 = ?1", [sha], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(kept, 1, "{slot}");
    }
    assert_eq!(
        one("SELECT reason FROM session_ends WHERE run_id = ?1"),
        "model_done"
    );
    assert!(
        one("SELECT detail_json FROM session_ends WHERE run_id = ?1").contains("mock-reported")
    );
    assert_eq!(
        one("SELECT text FROM refused_calls WHERE run_id = ?1"),
        "dance"
    );
    assert_eq!(
        one("SELECT cast(session AS TEXT) FROM step_sessions WHERE run_id = ?1"),
        "1"
    );
}

#[test]
fn the_recorded_tool_list_is_the_one_the_model_got() {
    let dir = told_run("record_why", "[store]\nwhy = true\n");
    let _stop = Stop(dir.1.clone());
    let (base, seen) = mock(vec![]);
    let out = play(&dir.1, &dir.0, &base, &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let c = rusqlite::Connection::open(Path::new(&dir.1).parent().unwrap().join("gruesight.db"))
        .unwrap();
    let tools: String = c
        .query_row(
            "SELECT body FROM texts WHERE sha256 = (SELECT json_extract(identity_json, '$.prompts.tools') FROM player_sessions)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(tools.contains("why this action"), "{tools}");
    assert!(
        seen.lock().unwrap()[0]
            .to_string()
            .contains("why this action")
    );
}
