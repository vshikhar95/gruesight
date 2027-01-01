//! Agent telemetry: wall stamps, header pointer, agent-ingest, agent-timeline, Perfetto process 2.
//! Everything here is synthetic: fake session ids, fake addresses, made-up timings.

use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_gruesight");
const SID: &str = "11111111-2222-4333-8444-555555555555";

fn game(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mock = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py");
    let toml = format!(
        "adapter = [\"python3\", {:?}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n",
        mock.to_str().unwrap()
    );
    fs::write(dir.join("gruesight.toml"), toml).unwrap();
    dir
}

/// Runs the binary; `session` sets CLAUDE_CODE_SESSION_ID (None removes it), config dir points at `cfg`.
fn pt(args: &[&str], session: Option<&str>, cfg: &Path) -> Output {
    let mut c = Command::new(BIN);
    c.args(args)
        .stdin(Stdio::null())
        .env("CLAUDE_CONFIG_DIR", cfg);
    match session {
        Some(s) => c.env("CLAUDE_CODE_SESSION_ID", s),
        None => c.env_remove("CLAUDE_CODE_SESSION_ID"),
    };
    c.output().unwrap()
}

fn ok(args: &[&str], session: Option<&str>, cfg: &Path) -> Output {
    let out = pt(args, session, cfg);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn text(o: &Output) -> String {
    String::from_utf8(o.stdout.clone()).unwrap()
}

fn new_run(g: &Path, session: Option<&str>, cfg: &Path) -> String {
    text(&ok(
        &["new", g.to_str().unwrap(), "--seed", "7"],
        session,
        cfg,
    ))
    .lines()
    .next()
    .unwrap()
    .strip_prefix("run ")
    .unwrap()
    .to_string()
}

fn jsonl(p: &Path) -> Vec<Value> {
    fs::read_to_string(p)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn ts(sec: f64) -> String {
    format!(
        "2026-01-01T00:{:02}:{:06.3}Z",
        (sec / 60.0) as u32,
        sec % 60.0
    )
}

/// A config dir holding a fake transcript for SID (its content must never be read).
fn config_dir(name: &str) -> PathBuf {
    let cfg = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&cfg);
    fs::create_dir_all(cfg.join("projects/proj")).unwrap();
    fs::write(
        cfg.join(format!("projects/proj/{SID}.jsonl")),
        "TRANSCRIPT-MUST-NOT-BE-READ\n",
    )
    .unwrap();
    cfg
}

fn rec(sec: f64, session: &str, name: &str, extra: Value) -> Value {
    let mut attrs = vec![
        json!({"key":"event.name","value":{"stringValue":name}}),
        json!({"key":"session.id","value":{"stringValue":session}}),
        json!({"key":"event.timestamp","value":{"stringValue":ts(sec)}}),
        json!({"key":"user.email","value":{"stringValue":"fake_email_value"}}),
        json!({"key":"user.id","value":{"stringValue":"fake-user-id"}}),
        json!({"key":"organization.id","value":{"stringValue":"fake-org-id"}}),
        json!({"key":"prompt.id","value":{"stringValue":"p1"}}),
        json!({"key":"event.sequence","value":{"intValue":format!("{}", (sec * 10.0) as u64)}}),
    ];
    for (k, v) in extra.as_object().unwrap() {
        let val = match v {
            Value::Number(n) if n.is_i64() => json!({"intValue": n.to_string()}),
            Value::Number(n) => json!({"doubleValue": n}),
            Value::Bool(b) => json!({"boolValue": b}),
            other => json!({"stringValue": other}),
        };
        attrs.push(json!({"key":k,"value":val}));
    }
    json!({"timeUnixNano":"1767225600000000000","body":{"stringValue":format!("claude_code.{name}")},"attributes":attrs})
}

/// Three real acts, then synthetic wall times: acts at 10.0, 11.0 and 20.0 s.
fn run_with_acts(name: &str) -> (String, PathBuf) {
    let cfg = config_dir(&format!("{name}_cfg"));
    let run = new_run(&game(name), Some(SID), &cfg);
    for c in ["hold right 25", "wait 40", "hold right 10"] {
        let mut args = vec!["act", &run];
        args.extend(c.split(' '));
        ok(&args, Some(SID), &cfg);
    }
    let mut stamps = jsonl(&Path::new(&run).join("wall.jsonl"));
    for (w, (s, e)) in stamps
        .iter_mut()
        .zip([(10.0, 10.5), (11.0, 11.5), (20.0, 20.4)])
    {
        w["wall_start"] = json!(ts(s));
        w["wall_end"] = json!(ts(e));
    }
    let out: String = stamps.iter().map(|w| w.to_string() + "\n").collect();
    fs::write(Path::new(&run).join("wall.jsonl"), out).unwrap();
    (run, cfg)
}

fn collector_file(run: &str) -> PathBuf {
    let tool_params = |cmd: &str| {
        json!({"bash_command": cmd.split(' ').next().unwrap(), "full_command": cmd, "description": "SECRETDESC"}).to_string()
    };
    let records = vec![
        rec(
            9.0,
            SID,
            "user_prompt",
            json!({"prompt":"TOPSECRETPROMPT","prompt_length":15}),
        ),
        rec(
            9.5,
            SID,
            "api_request",
            json!({"model":"claude-x","cost_usd":0.0123,"duration_ms":800,"input_tokens":1200,"output_tokens":34,"cache_read_tokens":5,"cache_creation_tokens":6,"request_id":"req1"}),
        ),
        rec(
            9.6,
            SID,
            "assistant_response",
            json!({"response":"TOPSECRETREPLY","response_length":14,"model":"claude-x","request_id":"req1"}),
        ),
        rec(9.7, SID, "api_request_body", json!({"body":"RAWBODY"})),
        rec(
            9.8,
            SID,
            "tool_decision",
            json!({"tool_name":"Bash","tool_use_id":"tu1","decision":"accept","source":"config"}),
        ),
        rec(
            11.6,
            SID,
            "tool_result",
            json!({"tool_name":"Bash","tool_use_id":"tu1","success":"true","duration_ms":1800,"decision_type":"accept",
            "tool_parameters":tool_params("gruesight act RUN hold right 25"),"error":"SECRETERR"}),
        ),
        rec(
            11.6,
            SID,
            "tool_result",
            json!({"tool_name":"Bash","tool_use_id":"tu2","success":"true","duration_ms":1800,"tool_parameters":tool_params("curl -H \"Authorization: Bearer abc123\" http://localhost/x")}),
        ),
        rec(
            11.7,
            "99999999-aaaa-bbbb-cccc-000000000000",
            "api_request",
            json!({"model":"other","input_tokens":1}),
        ),
    ];
    let line = json!({"resourceLogs":[{"resource":{"attributes":[{"key":"user.account_uuid","value":{"stringValue":"fake-acct"}}]},
        "scopeLogs":[{"scope":{"name":"com.anthropic.claude_code.events"},"logRecords":records}]}]});
    let p = Path::new(run).join("..").join(format!(
        "{}-otel.jsonl",
        Path::new(run).file_name().unwrap().to_string_lossy()
    ));
    // NUL padding and a junk line, as after a truncate while the collector runs
    fs::write(&p, format!("{}\n\0\0\0\0\n{{not json\n", line)).unwrap();
    p
}

#[test]
fn wall_stamps_header_and_unchanged_stdout() {
    let cfg = config_dir("agent_stamps_cfg");
    let g = game("agent_stamps");
    let (a, b) = (new_run(&g, Some(SID), &cfg), new_run(&g, None, &cfg));
    for c in ["hold right 25", "look", "wait 10"] {
        let mut args = vec!["act", ""];
        args.extend(c.split(' '));
        args[1] = &a;
        let oa = ok(&args, Some(SID), &cfg);
        args[1] = &b;
        let ob = ok(&args, None, &cfg);
        assert_eq!((oa.stdout, oa.stderr), (ob.stdout, ob.stderr), "{c}");
    }
    let trace = jsonl(&Path::new(&a).join("trace.jsonl"));
    let acts = trace.iter().filter(|r| r["kind"] == "act").count();
    let wall = jsonl(&Path::new(&a).join("wall.jsonl"));
    assert_eq!(acts, 2);
    assert_eq!(wall.len(), acts);
    assert_eq!(wall[0]["tick"], 0);
    assert_eq!(wall[0]["frames"], 25);
    assert_eq!(wall[0]["agent_session"], SID);
    assert!(wall[0]["command"].as_str().unwrap().contains("act"));
    assert!(wall[0]["wall_start"].as_str().unwrap().ends_with('Z'));
    assert!(
        !fs::read_to_string(Path::new(&a).join("trace.jsonl"))
            .unwrap()
            .contains("wall_")
    );
    assert_eq!(trace[0]["agent"]["session_id"], SID);
    assert_eq!(trace[0]["agent"]["source"], "claude-code");
    assert!(
        trace[0]["agent"]["transcript"]
            .as_str()
            .unwrap()
            .ends_with(&format!("{SID}.jsonl"))
    );
    let twin = jsonl(&Path::new(&b).join("trace.jsonl"));
    assert!(twin[0].get("agent").is_none());
    assert!(
        jsonl(&Path::new(&b).join("wall.jsonl"))[0]
            .get("agent_session")
            .is_none()
    );
}

#[test]
fn daemon_act_carries_client_session_and_command() {
    let cfg = config_dir("agent_daemon_cfg");
    let run = new_run(&game("agent_daemon"), None, &cfg);
    ok(&["daemon", "start", &run], None, &cfg);
    let r = std::panic::catch_unwind(|| {
        ok(&["act", &run, "hold", "right", "10"], Some(SID), &cfg);
        let wall = jsonl(&Path::new(&run).join("wall.jsonl"));
        assert_eq!(wall.len(), 1);
        assert_eq!(wall[0]["agent_session"], SID);
        let cmd = wall[0]["command"].as_str().unwrap();
        assert!(
            cmd.contains("act") && cmd.contains("hold right 10"),
            "{cmd}"
        );
    });
    let _ = pt(&["daemon", "stop", &run], None, &cfg);
    r.unwrap();
}

#[test]
fn ingest_timeline_and_perfetto() {
    let (run, cfg) = run_with_acts("agent_ingest");
    let otel = collector_file(&run);

    // default: no reply text
    let out = ok(
        &["agent-ingest", &run, "--otel", otel.to_str().unwrap()],
        None,
        &cfg,
    );
    let summary = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        summary.contains("acts matched 2, unmatched 1") && summary.contains("1 unparseable"),
        "{summary}"
    );
    let raw = fs::read_to_string(Path::new(&run).join("agent.jsonl")).unwrap();
    for banned in [
        "TOPSECRET",
        "RAWBODY",
        "SECRETDESC",
        "SECRETERR",
        "fake_email",
        "fake-user",
        "fake-org",
        "fake-acct",
        "9999",
        "TRANSCRIPT",
        "abc123",
        "Bearer",
    ] {
        assert!(!raw.contains(banned), "{banned} leaked:\n{raw}");
    }
    let ev = jsonl(&Path::new(&run).join("agent.jsonl"));
    let kinds: Vec<&str> = ev.iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        [
            "prompt",
            "model_request",
            "reply",
            "tool_decision",
            "tool_call",
            "tool_call"
        ],
        "{raw}"
    );
    assert_eq!(ev[0]["prompt_length"], 15);
    assert_eq!(ev[1]["input_tokens"], 1200);
    assert_eq!(ev[2]["response_length"], 14);
    assert!(ev[2].get("response").is_none());
    let tu1 = ev
        .iter()
        .find(|e| e["tool_use_id"] == "tu1" && e["kind"] == "tool_call")
        .unwrap();
    let tu2 = ev
        .iter()
        .find(|e| e["tool_use_id"] == "tu2" && e["kind"] == "tool_call")
        .unwrap();
    assert_eq!(
        tu1["acts"],
        json!([0, 25]),
        "1:N, and the gruesight command wins the parallel tie"
    );
    assert!(tu2.get("acts").is_none());
    assert_eq!(
        tu2["command"], "curl",
        "non-gruesight commands keep only the program name"
    );
    assert_eq!(tu1["command"], "gruesight act RUN hold right 25");
    assert_eq!(tu1["decision"], "accept");

    // opt-in: reply text kept, prompt text still not
    ok(
        &[
            "agent-ingest",
            &run,
            "--otel",
            otel.to_str().unwrap(),
            "--keep-replies",
        ],
        None,
        &cfg,
    );
    let raw = fs::read_to_string(Path::new(&run).join("agent.jsonl")).unwrap();
    assert!(
        raw.contains("TOPSECRETREPLY")
            && !raw.contains("TOPSECRETPROMPT")
            && !raw.contains("fake_email")
    );

    // timeline
    let tl = text(&ok(&["project", &run, "agent-timeline"], None, &cfg));
    for want in [
        "## Stats",
        "acts: 3 (2 matched to a tool call, 1 unmatched)",
        "tool calls: 2",
        "model requests: 1",
        "1200 in, 34 out",
        "$0.0123",
        "mean model latency: 800 ms",
        "prompt #1 (15 chars)",
        "reply: TOPSECRETREPLY",
        "tool call Bash (1800 ms)",
        "ticks 0→25 (+25 frames",
        "ticks 25→65",
        "(no tool call matched)",
        "### Turn 1",
    ] {
        assert!(tl.contains(want), "missing {want:?} in:\n{tl}");
    }
    assert!(!tl.contains("TOPSECRETPROMPT"));

    // perfetto: process 2 present, process 1 content intact
    ok(&["export-perfetto", &run], None, &cfg);
    let pf: Value =
        serde_json::from_str(&fs::read_to_string(Path::new(&run).join("perfetto.json")).unwrap())
            .unwrap();
    let evs = pf["traceEvents"].as_array().unwrap();
    let on = |tid: u64| {
        evs.iter()
            .filter(|e| e["pid"] == 2 && e["tid"] == tid && e["ph"] != "M")
            .count()
    };
    assert_eq!((on(1), on(2), on(3), on(4)), (2, 1, 2, 3));
    let p1 = evs.iter().filter(|e| e["pid"] == 1).count();

    // without the files: no process 2, same process 1
    for f in ["wall.jsonl", "agent.jsonl"] {
        fs::remove_file(Path::new(&run).join(f)).unwrap();
    }
    ok(&["export-perfetto", &run], None, &cfg);
    let pf: Value =
        serde_json::from_str(&fs::read_to_string(Path::new(&run).join("perfetto.json")).unwrap())
            .unwrap();
    let evs = pf["traceEvents"].as_array().unwrap();
    assert!(evs.iter().all(|e| e["pid"] == 1));
    assert_eq!(evs.len(), p1);
}

#[test]
fn ingest_needs_a_session() {
    let cfg = config_dir("agent_nosession_cfg");
    let run = new_run(&game("agent_nosession"), None, &cfg);
    let otel = Path::new(&run).join("x.jsonl");
    fs::write(&otel, "").unwrap();
    let out = pt(
        &["agent-ingest", &run, "--otel", otel.to_str().unwrap()],
        None,
        &cfg,
    );
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("--session"));
}

#[test]
fn timeline_lists_the_player_session_from_wall_distinct_from_the_creator() {
    let cfg = config_dir("agent_player_cfg");
    let player = "99999999-aaaa-bbbb-cccc-000000000001";
    fs::write(
        cfg.join(format!("projects/proj/{player}.jsonl")),
        "TRANSCRIPT-MUST-NOT-BE-READ\n",
    )
    .unwrap();
    let run = new_run(&game("agent_player"), Some(SID), &cfg); // creator = SID
    ok(&["act", &run, "wait", "5"], Some(player), &cfg); // player = another session
    let doc = text(&ok(&["project", &run, "agent-timeline"], None, &cfg));
    let tr = |s: &str| {
        cfg.join(format!("projects/proj/{s}.jsonl"))
            .to_string_lossy()
            .into_owned()
    };
    assert!(
        doc.contains(&format!("- player: {player} (transcript: {})", tr(player))),
        "{doc}"
    );
    assert!(
        doc.contains(&format!("- creator: {SID} (transcript: {})", tr(SID))),
        "{doc}"
    );
}
