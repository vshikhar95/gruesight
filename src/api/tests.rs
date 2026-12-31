//! Cross-resource tests against the copied fixtures in tests/fixtures/api, and shared test helpers.

use super::*;
use std::path::{Path, PathBuf};

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/api")
}

/// Games `mari0` and `sdlpop`, study `notes-probe-2026-11-28`.
pub fn ctx() -> Ctx {
    let f = fixtures();
    Ctx {
        roots: Roots::new(
            &[f.join("mari0"), f.join("sdlpop")],
            &[f.join("studies/notes-probe-2026-11-28")],
        ),
    }
}

/// Owner context over a scratch game `<tag>` with one run `r1`: the trace and inputs of mari0's probe-ckB-p01 plus
/// `files` (relative path, text) written beside them. The run is `<tag>/r1`.
pub fn scratch_run(tag: &str, files: &[(&str, &str)]) -> Ctx {
    let fx = fixtures().join("mari0");
    let game = std::env::temp_dir().join(format!("pt-api-scratch-{}/{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&game);
    let run = game.join("runs/r1");
    std::fs::create_dir_all(&run).unwrap();
    std::fs::copy(fx.join("playtrace.toml"), game.join("playtrace.toml")).unwrap();
    for f in ["trace.jsonl", "inputs.jsonl"] {
        std::fs::copy(fx.join("runs/probe-ckB-p01").join(f), run.join(f)).unwrap();
    }
    for (rel, text) in files {
        let p = run.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    Ctx {
        roots: Roots::new(&[game], &[]),
    }
}

fn typed<Q: serde::de::DeserializeOwned, R: serde::Serialize>(
    ctx: &Ctx,
    req: serde_json::Value,
    f: fn(&Ctx, Q) -> Result<R, ApiError>,
) -> Result<serde_json::Value, ApiError> {
    let q: Q = serde_path_to_error::deserialize(req)
        .map_err(|e| ApiError::usage(format!("bad request: {e}"), "check request fields"))?;
    serde_json::to_value(f(ctx, q)?).map_err(ApiError::internal)
}

/// Test-only dispatch for the resources used by `playtrace view`.
pub fn call(ctx: &Ctx, name: &str, req: serde_json::Value) -> Result<serde_json::Value, ApiError> {
    match name {
        "runs.list" => typed(ctx, req, runs::list),
        "run.show" => typed(ctx, req, runs::show),
        "run.timeline" => typed(ctx, req, timeline::timeline),
        "run.observations" => typed(ctx, req, timeline::observations),
        "run.group" => typed(ctx, req, timeline::group),
        "study.show" => typed(ctx, req, studies::show),
        _ => Err(ApiError::usage(
            format!("no resource {name:?}"),
            "check resource name",
        )),
    }
}

/// `call` and unwrap the data, panicking with the three-line error.
pub fn ok(name: &str, req: serde_json::Value) -> serde_json::Value {
    call(&ctx(), name, req).unwrap_or_else(|e| panic!("{name}: {}", e.text()))
}

fn response_schemas() -> Vec<(&'static str, schemars::Schema)> {
    vec![
        ("runs.list", schemars::schema_for!(runs::List)),
        ("run.show", schemars::schema_for!(runs::Show)),
        ("run.timeline", schemars::schema_for!(timeline::Timeline)),
        (
            "run.observations",
            schemars::schema_for!(timeline::Observations),
        ),
        ("run.group", schemars::schema_for!(timeline::Group)),
        ("study.show", schemars::schema_for!(studies::Show)),
    ]
}

/// Every `(definition, property)` that holds an untrusted string outside `Authored`, across all response schemas.
fn untrusted_without_author() -> std::collections::BTreeSet<String> {
    fn refs_untrusted(v: &serde_json::Value) -> bool {
        match v {
            serde_json::Value::Object(o) => {
                o.get("$ref")
                    .and_then(|r| r.as_str())
                    .is_some_and(|r| r.ends_with("/Untrusted") || r.ends_with("/UntrustedJson"))
                    || o.values().any(refs_untrusted)
            }
            serde_json::Value::Array(a) => a.iter().any(refs_untrusted),
            _ => false,
        }
    }
    let mut out = std::collections::BTreeSet::new();
    for (name, schema) in response_schemas() {
        let v = schema.to_value();
        let root = (name.to_string(), &v);
        let defs: Vec<(String, &serde_json::Value)> = v
            .get("$defs")
            .and_then(|d| d.as_object())
            .map(|d| d.iter().map(|(k, s)| (k.clone(), s)).collect())
            .unwrap_or_default();
        for (def, s) in std::iter::once(root).chain(defs) {
            if def == "Authored" {
                continue;
            }
            for (prop, ps) in s
                .get("properties")
                .and_then(|p| p.as_object())
                .into_iter()
                .flatten()
            {
                if refs_untrusted(ps) {
                    out.insert(format!("{def}.{prop}"));
                }
            }
        }
    }
    out
}

/// Untrusted text that is NOT model-written, so it carries no author: game output, human words, the
/// owner's or a script's files. Any new untrusted field must either go out as `Authored` or be added here with
/// its writer.
const NOT_MODEL_WRITTEN: &[(&str, &str)] = &[
    (
        "Cell.notes_by_kind",
        "judge counts (advisory; unpopulated until note judge exists)",
    ),
    ("CheckFinding.evidence", "playtrace check"),
    ("CheckFinding.reason", "playtrace check"),
    ("EventOut.data", "game"),
    (
        "NoteShown.kind",
        "judge label (advisory; unpopulated until note judge exists)",
    ),
    ("ResultFile.text", "a study script or the owner's report"),
    ("Row.player_tag", "human"),
    (
        "study.show.manifest",
        "the owner's study.toml (none exists yet)",
    ),
    ("Feedback.corrected", "human (the owner's corrections)"),
    ("Feedback.question", "the question set or the recorder"),
    ("Feedback.raw", "human"),
    ("Human.player_tag", "human"),
    ("Mark.label", "game (place names) or a feedback id"),
    ("PerRun.values", "a study script (probe-rows.json)"),
    ("Replay.error", "playtrace replay"),
];

#[test]
fn every_untrusted_field_has_an_author() {
    let found = untrusted_without_author();
    let allowed: std::collections::BTreeSet<String> = NOT_MODEL_WRITTEN
        .iter()
        .map(|(f, _)| f.to_string())
        .collect();
    let unmapped: Vec<_> = found.difference(&allowed).collect();
    assert!(
        unmapped.is_empty(),
        "untrusted fields with no author (make them `Authored` or list them): {unmapped:?}"
    );
    let stale: Vec<_> = allowed.difference(&found).collect();
    assert!(
        stale.is_empty(),
        "allowlist entries no schema has: {stale:?}"
    );
}

/// Plant markers in a copy of the fixtures (adapter argv, a header transcript path, an env var) and call every
/// viewer resource: no response may carry them, nor any absolute or home path.
#[test]
fn no_secrets_or_absolute_paths_in_any_response() {
    let tmp = std::env::temp_dir().join(format!("pt-api-markers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let copy = std::process::Command::new("cp")
        .arg("-R")
        .arg(fixtures())
        .arg(&tmp)
        .status()
        .unwrap();
    assert!(copy.success());
    let toml = tmp.join("mari0/playtrace.toml");
    let t = std::fs::read_to_string(&toml).unwrap().replacen(
        "adapter = [",
        "adapter = [\"SECRET_ARGV_MARK\", ",
        1,
    );
    assert!(t.contains("SECRET_ARGV_MARK"));
    std::fs::write(&toml, t).unwrap();
    let trace = tmp.join("mari0/runs/probe-ckB-p01/trace.jsonl");
    let text = std::fs::read_to_string(&trace).unwrap();
    let (first, rest) = text.split_once('\n').unwrap();
    let mut h: serde_json::Value = serde_json::from_str(first).unwrap();
    h["agent"] = serde_json::json!({"source": "agent", "session_id": "s", "transcript": "/Users/someone/.claude/SECRET_TRANSCRIPT_MARK.jsonl"});
    std::fs::write(&trace, format!("{h}\n{rest}")).unwrap();
    // SAFETY: test-only env var; nothing in the api reads the environment.
    unsafe { std::env::set_var("PT_API_SECRET_ENV", "SECRET_ENV_MARK") };
    let c = Ctx {
        roots: Roots::new(
            &[tmp.join("mari0"), tmp.join("sdlpop")],
            &[tmp.join("studies/notes-probe-2026-11-28")],
        ),
    };
    let mut out = vec![];
    let mut push = |name: &str, req: serde_json::Value| {
        let data =
            call(&c, name, req.clone()).unwrap_or_else(|e| panic!("{name} {req}: {}", e.text()));
        out.push(serde_json::to_string(&data).unwrap());
        data
    };
    let mut runs = vec![];
    for g in ["mari0", "sdlpop"] {
        let l = push("runs.list", serde_json::json!({"game": g, "limit": 1000}));
        runs.extend(
            l["runs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["run"].as_str().unwrap().to_string()),
        );
    }
    assert_eq!(runs.len(), 9);
    for r in &runs {
        push("run.show", serde_json::json!({"run": r}));
        push("run.observations", serde_json::json!({"run": r}));
        let tl = push("run.timeline", serde_json::json!({"run": r, "limit": 1000}));
        let n = tl["groups"].as_array().unwrap().len();
        for i in [0, n / 2, n.saturating_sub(1)]
            .into_iter()
            .filter(|_| n > 0)
        {
            push(
                "run.group",
                serde_json::json!({"run": r, "group": format!("{r}#{i}")}),
            );
        }
    }
    push(
        "study.show",
        serde_json::json!({"study": "notes-probe-2026-11-28"}),
    );
    let home = std::env::var("HOME").unwrap();
    for body in &out {
        for bad in [
            "SECRET_",
            "/Users/",
            "/private/",
            "/home/",
            "/tmp/",
            home.as_str(),
            tmp.to_str().unwrap(),
        ] {
            assert!(
                !body.contains(bad),
                "a response carries {bad:?}: …{}…",
                &body[body.find(bad).unwrap().saturating_sub(120)..]
                    [..240.min(body.len() - body.find(bad).unwrap().saturating_sub(120))]
            );
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

/// What a stored run's player did, in order.
pub enum Ev {
    /// `action`, how many ticks it runs, the observation text it returns.
    Step(&'static str, u64, &'static str),
    /// A `look` (an observation no step returned).
    Look(&'static str),
}

/// Owner context over a game `<tag>` whose workspace is its runs folder: run `<tag>/r1` has a `run.id`, its rows in
/// the database (made with the store's own commit functions) and a model on record. The run dir's `wall.jsonl`
/// is a decoy (the daemon's argv), so a timeline that read it would show.
pub fn stored_run(tag: &str, evs: &[Ev]) -> (Ctx, rusqlite::Connection) {
    use crate::store::commit::{InputRow, StepOutcome, StepWall, commit_step, record_look};
    use crate::store::runs::NewRun;
    let game = std::env::temp_dir().join(format!("pt-api-stored-{}/{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&game);
    let runs = game.join("runs");
    std::fs::create_dir_all(runs.join("r1/cycle")).unwrap();
    std::fs::copy(
        fixtures().join("mari0/playtrace.toml"),
        game.join("playtrace.toml"),
    )
    .unwrap();
    std::fs::write(
        runs.join("r1/cycle/claude.json"),
        r#"{"modelUsage":{"claude-haiku-5-5":{}}}"#,
    )
    .unwrap();
    let mut c = crate::store::open(&runs).unwrap();
    let id = crate::store::testkit::new_run(
        &mut c,
        NewRun {
            label: Some("r1".into()),
            ..Default::default()
        },
    );
    let (mut seq, mut tick) = (0, 0);
    for e in evs {
        match e {
            Ev::Look(t) => record_look(&mut c, &id, tick, t).unwrap(),
            Ev::Step(action, ticks, text) => {
                let o = StepOutcome {
                    inputs: vec![InputRow {
                        start_tick: tick,
                        ticks: *ticks,
                        buttons: r#"["right"]"#.into(),
                    }],
                    events: vec![],
                    hashes: vec![],
                    tick_after: tick + ticks,
                    text: (*text).into(),
                    dropped_inputs: 0,
                };
                commit_step(
                    &mut c,
                    &id,
                    seq,
                    action,
                    StepWall::new("2026-11-30T10:00:00.000Z", "2026-11-30T10:00:00.250Z"),
                    o,
                )
                .unwrap();
                seq += 1;
                tick += ticks;
            }
        }
    }
    crate::store::runs::write_run_id(&runs.join("r1"), &id).unwrap();
    crate::store::export::project_run(&c, &id, &runs.join("r1")).unwrap();
    let decoy = r#"{"tick":0,"frames":5,"wall_start":"2026-11-30T10:00:00.000Z","wall_end":"2026-11-30T10:00:00.010Z","command":"/home/x/bin/playtrace mcp","agent_session":null}"#;
    std::fs::write(runs.join("r1/wall.jsonl"), format!("{decoy}\n")).unwrap();
    (
        Ctx {
            roots: Roots::new(&[game], &[]),
        },
        c,
    )
}
