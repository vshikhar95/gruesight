//! surface.json written by `gruesight mcp`: fields, per-field hashes, stability across launches, no paths.

use rmcp::{RoleClient, ServiceExt, service::RunningService, transport::TokioChildProcess};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Std;

const BIN: &str = env!("CARGO_BIN_EXE_gruesight");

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
    let out = Std::new(BIN)
        .args(["new", dir.to_str().unwrap()])
        .output()
        .unwrap();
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

async fn launch(run: &str, game: &Path, extra: &[&str]) -> RunningService<RoleClient, ()> {
    let mut c = tokio::process::Command::new(BIN);
    c.args(["mcp", "--run", run, "--game", game.to_str().unwrap()])
        .args(extra);
    ().serve(TokioChildProcess::new(c).unwrap()).await.unwrap()
}

/// Wait for the server's post-initialize write of `cycle/<name>`.
async fn surface(run: &str, name: &str) -> Value {
    let p = Path::new(run).join("cycle").join(name);
    for _ in 0..100 {
        if let Ok(s) = fs::read_to_string(&p) {
            return serde_json::from_str(&s).unwrap();
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("{} not written", p.display());
}

fn sha(s: &Value, k: &str) -> String {
    s[k]["sha256"]
        .as_str()
        .unwrap_or_else(|| panic!("{k} has no sha256"))
        .to_string()
}

fn prompt_json(dir: &Path, name: &str, extra: &[&str]) -> PathBuf {
    let o = Std::new(BIN)
        .args(["prompt", "--transport", "mcp", "--acts", "20", "--json"])
        .args(extra)
        .output()
        .unwrap();
    assert!(o.status.success());
    let f = dir.join(name);
    fs::write(&f, o.stdout).unwrap();
    f
}

#[tokio::test]
async fn surface_written_stable_and_pathless() {
    let (g, run) = new_run("surface_basic");
    let _stop = Stop(run.clone());
    let pj = prompt_json(&g, "p.json", &[]);
    let extra = [
        "--client-model",
        "m-1",
        "--client-flags=--x --y",
        "--prompt-json",
        pj.to_str().unwrap(),
    ];
    let c = launch(&run, &g, &extra).await;
    let s1 = surface(&run, "surface.json").await;
    c.cancel().await.unwrap();
    let c = launch(&run, &g, &extra).await;
    let s2 = surface(&run, "surface-1.json").await;
    c.cancel().await.unwrap();

    for k in [
        "tools",
        "instructions",
        "help",
        "player_text",
        "settings",
        "transport",
        "role",
        "client",
        "template_id",
        "system",
        "user",
    ] {
        assert_eq!(sha(&s1, k), sha(&s2, k), "{k}");
    }
    assert!(
        s1["player_text"]["value"]
            .as_object()
            .is_some_and(|t| t.len() > 100),
        "the table is recorded"
    );
    assert_eq!(
        s1["settings"]["value"],
        serde_json::json!({"budget_shown": "hidden", "claims_told": false, "note_limit": 500, "step_budget": null})
    );
    assert_eq!(s1["transport"]["value"], "mcp");
    assert_eq!(s1["role"]["value"], "player");
    assert_eq!(s1["template_id"]["value"], "player-2");
    let names: Vec<&str> = s1["tools"]["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["help", "look", "step"], "sorted by name");
    assert!(
        s1["instructions"]["value"]
            .as_str()
            .unwrap()
            .contains("send the same step again: it will not run twice")
    );
    assert!(s1["help"]["value"].as_str().unwrap().contains("look"));
    assert!(s1["client"]["value"]["name"].is_string());
    assert_eq!(
        (
            s1["client"]["value"]["model"].as_str(),
            s1["client"]["value"]["flags"].as_str()
        ),
        (Some("m-1"), Some("--x --y"))
    );
    assert!(s1["tool_names_seen"]["value"].is_null() && s1["isolation"].is_null());
    // no path strings: not the run dir, the game dir or the target tmp dir
    let raw = fs::read_to_string(Path::new(&run).join("cycle/surface.json")).unwrap();
    for p in [
        run.as_str(),
        g.to_str().unwrap(),
        env!("CARGO_TARGET_TMPDIR"),
    ] {
        assert!(!raw.contains(p), "surface.json contains {p}");
    }
    // `help` did not advance or record anything
    assert!(
        fs::read_to_string(Path::new(&run).join("inputs.jsonl"))
            .unwrap_or_default()
            .trim()
            .is_empty()
    );
}

#[tokio::test]
async fn read_arms_share_hashes_and_only_tools_differ_from_none() {
    let (g, run) = new_run("surface_arms");
    let _stop = Stop(run.clone());
    let nb = g.join("nb.jsonl");
    let read_p = prompt_json(&g, "read.json", &["--notebook-read", "--notebook-write"]);
    let none_p = prompt_json(&g, "none.json", &[]);
    let (n, r) = (nb.to_str().unwrap(), read_p.to_str().unwrap());

    // read arm, empty notebook, then read arm with content: same system/help/template/tools
    let c = launch(&run, &g, &["--notebook", n, "--prompt-json", r]).await;
    let empty = surface(&run, "surface.json").await;
    c.cancel().await.unwrap();
    fs::write(&nb, "").unwrap();
    let c = launch(&run, &g, &["--notebook", n, "--prompt-json", r]).await;
    let filled = surface(&run, "surface-1.json").await;
    c.cancel().await.unwrap();
    for k in [
        "tools",
        "instructions",
        "help",
        "player_text",
        "settings",
        "template_id",
        "system",
        "user",
        "transport",
        "role",
        "client",
    ] {
        assert_eq!(sha(&empty, k), sha(&filled, k), "{k}");
    }

    // no-memory arm: help carries the notes line only with a notebook, so it too is a per-field difference; template_id is equal
    let c = launch(&run, &g, &["--prompt-json", none_p.to_str().unwrap()]).await;
    let none = surface(&run, "surface-2.json").await;
    c.cancel().await.unwrap();
    assert_ne!(sha(&none, "help"), sha(&empty, "help"));
    assert_ne!(sha(&none, "system"), sha(&empty, "system"));
    assert_eq!(sha(&none, "template_id"), sha(&empty, "template_id"));
    assert_ne!(sha(&none, "tools"), sha(&empty, "tools"));
    assert_eq!(
        empty["tools"]["value"].as_array().unwrap().len(),
        6,
        "step, look, help, save_note, replace_note, list_notes"
    );
}

#[test]
fn surface_fill_sets_names_and_refuses_other_files() {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("surface_fill");
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    let f = d.join("surface.json");
    let field = |v: Value| serde_json::json!({"sha256": null, "value": v});
    fs::write(&f, serde_json::json!({"tools": field(Value::Null), "client": field(serde_json::json!({"name": "codex"})), "tool_names_seen": {"sha256": null, "value": null}}).to_string()).unwrap();
    let run = |p: &Path| {
        Std::new(BIN)
            .args([
                "surface-fill",
                p.to_str().unwrap(),
                "--tool-names-seen",
                "b,a",
                "--source",
                "src",
                "--client-json",
                r#"{"code_mode":true}"#,
            ])
            .output()
            .unwrap()
    };
    assert!(run(&f).status.success());
    let v: Value = serde_json::from_str(&fs::read_to_string(&f).unwrap()).unwrap();
    assert_eq!(v["tool_names_seen"]["value"], serde_json::json!(["a", "b"]));
    assert_eq!(v["tool_names_seen"]["source"], "src");
    // sha256 of the compact key-sorted JSON, same as every other field
    let sha = |x: &Value| {
        std::str::from_utf8(
            &Std::new("shasum")
                .args(["-a", "256"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .map(|mut c| {
                    use std::io::Write;
                    c.stdin
                        .take()
                        .unwrap()
                        .write_all(x.to_string().as_bytes())
                        .unwrap();
                    c.wait_with_output().unwrap().stdout
                })
                .unwrap()[..64],
        )
        .unwrap()
        .to_string()
    };
    assert_eq!(
        v["tool_names_seen"]["sha256"],
        sha(&v["tool_names_seen"]["value"])
    );
    assert_eq!(
        v["client"]["value"],
        serde_json::json!({"name": "codex", "code_mode": true})
    );
    assert_eq!(v["client"]["sha256"], sha(&v["client"]["value"]));
    let other = d.join("other.json");
    fs::write(&other, "{\"a\":1}").unwrap();
    assert!(!run(&other).status.success());
}
