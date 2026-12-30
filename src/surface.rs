//! `surface.json`: everything the model reads for one session, per field with a sha256 (agent-ux spec §4.7).
//! Fields are compared one by one across sessions, never as one aggregate hash.

use crate::player::ToolDef;
use anyhow::Result;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub struct Surface<'a> {
    pub tools: &'a [ToolDef],
    /// The MCP `instructions` string; `None` on transports without one.
    pub instructions: Option<&'a str>,
    /// The run's `budget_shown`, `claims_told` and `note_limit`: the settings that change what a player reads.
    pub knobs: &'a crate::player_text::Knobs,
    /// The output of `act help` under the role.
    pub help: &'a str,
    /// Both variants of `help` (`{shell, tools}`): the shell one lists `hash`, `layout` and `quit`, which a tool transport has no tool for.
    pub help_variants: Value,
    pub transport: &'a str,
    pub role: &'a str,
    /// `{name, version, model, flags}`; unknown parts are null.
    pub client: Value,
    /// The output of `playtrace prompt --json`: template_id, system, user.
    pub prompt: Option<&'a Value>,
}

fn sha(v: &Value) -> String {
    // serde_json maps are sorted (no preserve_order), so this is a canonical encoding
    crate::notebook::sha_hex(v.to_string().as_bytes())
}

pub fn field(v: Value) -> Value {
    json!({"sha256": sha(&v), "value": v})
}

pub fn build(s: &Surface) -> Value {
    let mut tools: Vec<&ToolDef> = s.tools.iter().collect();
    tools.sort_by_key(|t| t.name);
    let tools: Vec<Value> = tools
        .iter()
        .map(|t| json!({"name": t.name, "description": t.description, "inputSchema": t.schema}))
        .collect();
    let p = |k: &str| s.prompt.map_or(Value::Null, |p| p[k].clone());
    json!({
        "tools": field(Value::Array(tools)),
        "tool_names_seen": {"sha256": null, "value": null, "note": "filled by the launcher from the client's init metadata (isolation check), not by the server"},
        "instructions": field(s.instructions.map_or(Value::Null, |i| json!(i))),
        "help": field(json!(s.help)),
        "help_variants": field(s.help_variants.clone()),
        // every string a player can read that is not a tool, the instructions, help or a prompt: errors, fix lines, tips (`player_text.rs`)
        "player_text": field(crate::player_text::table()),
        "settings": field(s.knobs.json()),
        "transport": field(json!(s.transport)),
        "role": field(json!(s.role)),
        "client": field(s.client.clone()),
        "template_id": field(p("template_id")),
        "system": field(p("system")),
        "user": field(p("user")),
        "isolation": null,
    })
}

/// `<run>/cycle/surface.json`, or `surface-<n>.json` (n = 1, 2, ...) when that exists; returns the path written.
pub fn write(run: &Path, surface: &Value) -> Result<PathBuf> {
    let dir = run.join("cycle");
    std::fs::create_dir_all(&dir)?;
    let mut path = dir.join("surface.json");
    let mut n = 0;
    while path.exists() {
        n += 1;
        path = dir.join(format!("surface-{n}.json"));
    }
    std::fs::write(&path, serde_json::to_string_pretty(surface)? + "\n")?;
    Ok(path)
}

/// `playtrace surface-fill`: set `tool_names_seen` (sorted) and optionally merge extra `client` fields, recomputing their hashes.
pub fn fill(
    path: &Path,
    names: &str,
    source: Option<&str>,
    client_json: Option<&str>,
) -> Result<()> {
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    anyhow::ensure!(
        v.get("tool_names_seen").is_some() && v.get("tools").is_some() && v.get("client").is_some(),
        "{} is not a surface.json",
        path.display()
    );
    let mut names: Vec<&str> = names
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .collect();
    names.sort_unstable();
    names.dedup();
    let mut seen = field(json!(names));
    seen["source"] = json!(source);
    v["tool_names_seen"] = seen;
    if let Some(extra) = client_json {
        let Value::Object(extra) = serde_json::from_str(extra)? else {
            anyhow::bail!("--client-json must be a JSON object")
        };
        let mut client = v["client"]["value"].clone();
        if !client.is_object() {
            client = json!({});
        }
        client.as_object_mut().unwrap().extend(extra);
        v["client"] = field(client);
    }
    std::fs::write(path, serde_json::to_string_pretty(&v)? + "\n")?;
    Ok(())
}
