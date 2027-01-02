//! Two runs that differ in one thing must not export the same. Each case changes one thing, exports both
//! runs and names the file that has to tell them apart; the control case changes nothing and everything but
//! the run's own id and creation time must be identical. The last two tests fail when a `play` flag or a
//! `[store]` setting is added and the record does not hold it.

mod common;

use common::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;

#[derive(Clone)]
struct Case {
    config: &'static str,
    play: Vec<&'static str>,
    model: &'static str,
    /// The provider's replies, in order; after them it says it is done. `{"status": n}` is an HTTP failure.
    replies: Vec<Value>,
    /// `act` calls made after the play, as the arguments before and after the run.
    then: Vec<(Vec<&'static str>, Vec<&'static str>)>,
}

impl Default for Case {
    fn default() -> Case {
        Case {
            config: "[store]\n",
            play: vec![],
            model: "model-a",
            replies: vec![step("hold right 5")],
            then: vec![],
        }
    }
}

fn step(action: &str) -> Value {
    let args = json!({"action": action}).to_string();
    json!({"model": "served-a", "choices": [{"finish_reason": "tool_calls", "message": {"role": "assistant", "content": null,
        "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "step", "arguments": args}}]}}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 2}})
}

/// A local OpenAI-format server that answers with `replies`, then with a closing sentence.
fn provider(replies: Vec<Value>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", l.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut replies = replies.into_iter();
        while let Ok((mut sock, _)) = l.accept() {
            let mut buf = Vec::new();
            let mut tmp = [0u8; 8192];
            loop {
                let n = sock.read(&mut tmp).unwrap_or(0);
                buf.extend_from_slice(&tmp[..n]);
                let text = String::from_utf8_lossy(&buf).to_lowercase();
                let whole = text.find("\r\n\r\n").is_some_and(|h| {
                    let len = text[..h]
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .map_or(0, |v| v.trim().parse::<usize>().unwrap());
                    buf.len() >= h + 4 + len
                });
                if n == 0 || whole {
                    break;
                }
            }
            let reply = replies.next().unwrap_or_else(|| {
                json!({"model": "served-a", "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "done"}}],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 3}})
            });
            let status = reply["status"].as_u64().unwrap_or(200);
            let body = reply.to_string();
            let _ = write!(
                sock,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    base
}

/// The export of one case, by file, with the run's id and creation time masked. `export.json` only repeats
/// the other files' hashes.
fn export(name: &str, case: &Case) -> BTreeMap<String, String> {
    let g = game_with_toml(name, &[], "");
    let cfg = g.join("run.toml");
    std::fs::write(&cfg, case.config).unwrap();
    let run = new_run(&g, &["--config", cfg.to_str().unwrap()]);
    let base = provider(case.replies.clone());
    let mut args = vec![
        "play",
        "--run",
        &run,
        "--game",
        g.to_str().unwrap(),
        "--provider",
        "local",
        "--base-url",
        &base,
        "--model",
        case.model,
    ];
    args.extend(&case.play);
    // a provider failure exits non-zero, and is what that case is about
    let _ = pt(&args);
    for (before, after) in &case.then {
        let mut args = vec!["act"];
        args.extend(before);
        args.push(&run);
        args.extend(after);
        let _ = pt(&args);
    }
    let ws = Path::new(&run).parent().unwrap().to_str().unwrap();
    let out = tempfile::tempdir().unwrap();
    let dir = out.path().join("e");
    let o = pt_env(
        &["export", &run, dir.to_str().unwrap()],
        &[("GRUESIGHT_WORKSPACE", ws)],
        "",
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let _ = pt(&["daemon", "stop", &run]);
    let id = std::fs::read_to_string(Path::new(&run).join("run.id")).unwrap();
    std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.file_name() != "export.json")
        .map(|e| {
            let text = std::fs::read_to_string(e.path())
                .unwrap()
                .replace(id.trim(), "RUN");
            let lines: Vec<String> = text
                .lines()
                .map(|l| {
                    let mut v: Value = serde_json::from_str(l).unwrap();
                    if let Some(o) = v.as_object_mut() {
                        o.remove("created");
                    }
                    v.to_string()
                })
                .collect();
            (e.file_name().into_string().unwrap(), lines.join("\n"))
        })
        .collect()
}

fn differing(name: &str, a: &Case, b: &Case) -> BTreeSet<String> {
    let a = export(&format!("pair_{name}_a"), a);
    let b = export(&format!("pair_{name}_b"), b);
    a.keys()
        .chain(b.keys())
        .filter(|k| a.get(*k) != b.get(*k))
        .cloned()
        .collect()
}

fn assert_told_apart(name: &str, b: Case, by: &str) {
    let d = differing(name, &Case::default(), &b);
    assert!(d.contains(by), "{name}: expected {by} to differ, got {d:?}");
}

#[test]
fn the_same_setup_twice_exports_the_same() {
    let d = differing("same", &Case::default(), &Case::default());
    assert!(d.is_empty(), "{d:?}");
}

#[test]
fn another_model_prompt_or_served_model_shows() {
    assert_told_apart(
        "model",
        Case {
            model: "model-b",
            ..Case::default()
        },
        "sessions.jsonl",
    );
    assert_told_apart(
        "user",
        Case {
            play: vec!["--prompt", "Go left."],
            ..Case::default()
        },
        "texts.jsonl",
    );
    let mut served = Case::default();
    served.replies[0]["provider"] = json!("SomeHost");
    assert_told_apart("host", served, "sessions.jsonl");
}

#[test]
fn another_limit_goal_or_history_shows() {
    assert_told_apart(
        "limit",
        Case {
            play: vec!["--max-turns", "9"],
            ..Case::default()
        },
        "sessions.jsonl",
    );
    assert_told_apart(
        "goal",
        Case {
            config: "[store]\ngoal = \"coin\"\n",
            ..Case::default()
        },
        "sessions.jsonl",
    );
    assert_told_apart(
        "history",
        Case {
            config: "[store]\nhistory_steps = 1\n",
            ..Case::default()
        },
        "sessions.jsonl",
    );
}

#[test]
fn a_refused_command_or_a_provider_failure_shows() {
    let refused = Case {
        replies: vec![step("dance"), step("hold right 5")],
        ..Case::default()
    };
    assert_told_apart("refused", refused, "calls.jsonl");
    let failed = Case {
        replies: vec![step("hold right 5"), json!({"status": 400, "error": "no"})],
        ..Case::default()
    };
    assert_told_apart("failed", failed, "sessions.jsonl");
}

#[test]
fn a_second_player_and_who_it_is_show() {
    let with = |who: Vec<&'static str>| Case {
        then: vec![(who, vec!["hold", "right", "5"])],
        ..Case::default()
    };
    assert_told_apart("second", with(vec![]), "calls.jsonl");
    let d = differing(
        "who",
        &with(vec!["--as", "person"]),
        &with(vec!["--as", "script"]),
    );
    assert!(d.contains("sessions.jsonl"), "{d:?}");
}

/// The identity of the session a default `play` records.
fn identity(name: &str) -> Value {
    let files = export(name, &Case::default());
    let first: Value =
        serde_json::from_str(files["sessions.jsonl"].lines().next().unwrap()).unwrap();
    first["identity"].clone()
}

#[test]
fn every_store_setting_is_in_the_record() {
    let g = game_with_toml("pair_store", &[], "");
    let cfg = g.join("run.toml");
    std::fs::write(&cfg, "[store]\n").unwrap();
    let checked: Value =
        serde_json::from_str(&ok(&["config", "check", cfg.to_str().unwrap(), "--json"])).unwrap();
    let recorded = identity("pair_store_run")["settings"].clone();
    for key in checked["store"].as_object().unwrap().keys() {
        assert!(
            recorded.get(key).is_some(),
            "[store] {key} is not in the session record (src/resolved.rs)"
        );
    }
}

#[test]
fn every_play_flag_is_in_the_record_or_says_why_not() {
    // `Ok`: where the session identity holds it. `Err`: why it does not have to.
    let flags: &[(&str, Result<&str, &str>)] = &[
        ("role", Ok("/limits/binding/role")),
        ("memory-write", Ok("/limits/binding/memory_write")),
        ("notes-mode", Ok("/limits/binding/notes_mode")),
        (
            "experience-since-fork",
            Ok("/limits/binding/experience_since_fork"),
        ),
        ("strict", Ok("/limits/binding/strict")),
        ("facts", Ok("/limits/binding/facts")),
        ("notebook", Ok("/memory")),
        ("provider", Ok("/model/provider")),
        ("base-url", Ok("/model/server")),
        ("model", Ok("/model/asked")),
        ("reasoning", Ok("/model/reasoning")),
        ("host", Ok("/model/host_pinned")),
        ("max-turns", Ok("/limits/max_turns")),
        ("max-acts", Ok("/limits/max_acts")),
        ("max-tool-errors", Ok("/limits/max_tool_errors")),
        ("max-tokens", Ok("/limits/max_tokens")),
        ("stop-on", Ok("/limits/stop_on")),
        ("max-cost-usd", Ok("/limits/max_cost_usd")),
        ("allow-unknown-cost", Ok("/limits/allow_unknown_cost")),
        ("allow-paid", Ok("/limits/allow_paid")),
        ("system", Ok("/prompts/system")),
        ("prompt", Ok("/prompts/user")),
        ("resume", Ok("/limits/resume")),
        ("ask", Ok("/limits/ask")),
        ("run", Err("names the run that is recorded")),
        ("game", Err("the run's header names the game and its build")),
        ("api-key-env", Err("the name of a key is never recorded")),
        ("record", Err("where an after-run call writes its files")),
        ("help", Err("prints this list")),
    ];
    let help = ok(&["play", "--help"]);
    let offered: BTreeSet<&str> = help
        .lines()
        .filter_map(|l| {
            let l = l.trim_start();
            let l = l.strip_prefix("-h, ").unwrap_or(l).strip_prefix("--")?;
            l.split(|c: char| !(c.is_ascii_lowercase() || c == '-'))
                .next()
        })
        .collect();
    let listed: BTreeSet<&str> = flags.iter().map(|f| f.0).collect();
    assert_eq!(
        offered, listed,
        "a `play` flag is new or gone: record it (src/play.rs), then list it here"
    );
    let recorded = identity("pair_flags_run");
    for (flag, at) in flags {
        if let Ok(path) = at {
            assert!(
                recorded.pointer(path).is_some(),
                "--{flag}: nothing at {path}"
            );
        }
    }
}
