//! Who is playing a run, and with what: builds a session's identity and writes the session rows
//! (`store::sessions`). Two sessions with the same identity differ in nothing gruesight can see, apart from
//! the model's own sampling. Recording never fails a call: a failure is a warning on stderr.
//!
//! An identity holds no path, command line, key name, URL or time, so it can be exported as it is.

use crate::resolved::{ResolvedSettings, resolved_settings};
use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Model,
    Person,
    Script,
    #[default]
    Unknown,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Model => "model",
            Kind::Person => "person",
            Kind::Script => "script",
            Kind::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Model {
    pub asked: String,
    pub provider: Option<String>,
    /// The host name of the server asked, never its full URL.
    pub server: Option<String>,
    /// The serving host the request was pinned to (OpenRouter `--host`).
    pub host_pinned: Option<String>,
    pub reasoning: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Client {
    pub name: String,
    pub version: Option<String>,
}

/// What the caller knows about itself.
#[derive(Default)]
pub struct Who<'a> {
    pub kind: Kind,
    /// `play`, `mcp`, `act`, `session` or `autoplay`.
    pub driver: &'static str,
    pub client: Option<Client>,
    pub model: Option<Model>,
    /// `observed` (gruesight made the requests), `declared` (the caller said so) or `unknown`.
    pub source: &'static str,
    /// Texts the player is given, by slot (`system`, `user`, `help`, `instructions`, `tools`).
    pub texts: Vec<(&'static str, String)>,
    /// The limits and stop rules of this invocation.
    pub limits: Option<Value>,
    /// Code that presses the buttons for the player, and how it is set up.
    pub controller: Option<Value>,
    pub reuse: bool,
    pub game: Option<&'a Path>,
}

#[derive(Serialize)]
struct Memory {
    entries: usize,
    sha256: String,
}

#[derive(Serialize)]
struct Core {
    version: String,
    commit: Option<String>,
    binary_sha256: Option<String>,
    os: &'static str,
    arch: &'static str,
}

#[derive(Serialize)]
struct Identity<'a> {
    kind: Kind,
    driver: &'a str,
    client: &'a Option<Client>,
    model: &'a Option<Model>,
    source: &'a str,
    prompts: BTreeMap<&'a str, String>,
    settings: ResolvedSettings,
    limits: &'a Option<Value>,
    controller: &'a Option<Value>,
    /// The notes the player could read when the session opened.
    memory: Option<Memory>,
    core: Core,
}

fn database(dir: &Path, game: Option<&Path>) -> Result<(rusqlite::Connection, String)> {
    let (workspace, id) = crate::workspace::locate(dir, game)?;
    Ok((crate::store::open(&workspace)?, id))
}

/// The hash of the running binary, kept beside the database so that one-shot calls do not hash it again.
fn binary_sha(workspace: &Path) -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let meta = std::fs::metadata(&exe).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    let key = format!("{} {}", meta.len(), mtime.as_nanos());
    let cache: PathBuf = workspace.join("private").join("binary-sha");
    if let Ok(text) = std::fs::read_to_string(&cache)
        && let Some((have, sha)) = text.trim_end().rsplit_once(' ')
        && have == key
        // a file another process is still writing holds part of a hash
        && sha.len() == 64
        && sha.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Some(sha.to_owned());
    }
    let sha = crate::notebook::sha_hex(&std::fs::read(&exe).ok()?);
    let _ = std::fs::create_dir_all(workspace.join("private"))
        .and_then(|()| std::fs::write(&cache, format!("{key} {sha}\n")));
    Some(sha)
}

fn memory(dir: &Path, game: Option<&Path>) -> Result<Option<Memory>> {
    let header = crate::settings::header_of(dir).context("no run header")?;
    let s = crate::settings::RunSettings::of(&header);
    if !s.read {
        return Ok(None);
    }
    let g = crate::config::Game::for_run_live(dir, game)?;
    let runs = g.runs_dir();
    let path = s
        .notebook_path(&runs)?
        .unwrap_or_else(|| crate::notebook::path_for(&g, None));
    let lines = crate::notebook::Reader::new(path, runs, &header)
        .strict(s.strict)
        .visible_lines();
    Ok(Some(Memory {
        entries: lines.len(),
        sha256: crate::notebook::sha_hex(lines.join("\n").as_bytes()),
    }))
}

fn try_open(dir: &Path, who: &Who) -> Result<u64> {
    let (workspace, id) = crate::workspace::locate(dir, who.game)?;
    let mut c = crate::store::open(&workspace)?;
    let stamp = crate::protocol::CoreStamp::current();
    let identity = Identity {
        kind: who.kind,
        driver: who.driver,
        client: &who.client,
        model: &who.model,
        source: who.source,
        prompts: who
            .texts
            .iter()
            .map(|(slot, body)| (*slot, crate::notebook::sha_hex(body.as_bytes())))
            .collect(),
        settings: resolved_settings(dir, who.game)?,
        limits: &who.limits,
        controller: &who.controller,
        memory: memory(dir, who.game)?,
        core: Core {
            version: stamp.version,
            commit: stamp.sha,
            binary_sha256: binary_sha(&workspace),
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        },
    };
    // through `Value`, whose maps are sorted: one identity has one spelling
    let json = serde_json::to_value(&identity)?.to_string();
    let texts: Vec<&str> = who.texts.iter().map(|(_, body)| body.as_str()).collect();
    crate::store::sessions::open_session(
        &mut c,
        &id,
        &crate::store::sessions::NewSession {
            kind: who.kind.as_str(),
            identity_json: &json,
            texts: &texts,
            reuse: who.reuse,
        },
    )
}

/// A recording failure. The error can name a path, which a player (a run under a role) is not shown.
pub(crate) fn warn(what: &str, e: &anyhow::Error) {
    if crate::outcome::role() {
        crate::lexicon::warn(&format!("warning: {what}"));
    } else {
        crate::lexicon::warn(&format!("warning: {what}: {e:#}"));
    }
}

/// The session of the caller on the run in `dir`, or `None` (with a warning) when it could not be recorded.
pub fn open(dir: &Path, who: &Who) -> Option<u64> {
    try_open(dir, who)
        .map_err(|e| warn("this session was not recorded", &e))
        .ok()
}

/// How a session stopped.
pub fn end(
    dir: &Path,
    game: Option<&Path>,
    session: Option<u64>,
    reason: &str,
    detail: Option<Value>,
) {
    let Some(n) = session else { return };
    let res = database(dir, game).and_then(|(mut c, id)| {
        let detail = detail.map(|d| d.to_string());
        crate::store::sessions::end_session(&mut c, &id, n, reason, detail.as_deref())
    });
    if let Err(e) = res {
        warn("the end of the session was not recorded", &e);
    }
}

/// A call that ran nothing.
pub fn refused(dir: &Path, game: Option<&Path>, session: Option<u64>, text: &str, reason: &str) {
    let res = database(dir, game)
        .and_then(|(c, id)| crate::store::sessions::refused_call(&c, &id, session, text, reason));
    if let Err(e) = res {
        warn("a refused call was not recorded", &e);
    }
}

/// `--as`: who a person or a script says it is on `act` and `session`.
#[derive(Debug, Clone)]
pub struct Declared {
    pub kind: Kind,
    pub model: Option<Model>,
}

impl std::str::FromStr for Declared {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Declared, String> {
        let kind = match s {
            "person" => Kind::Person,
            "script" => Kind::Script,
            _ => match s.strip_prefix("model:").filter(|m| !m.is_empty()) {
                Some(m) => {
                    return Ok(Declared {
                        kind: Kind::Model,
                        model: Some(Model {
                            asked: m.into(),
                            ..Model::default()
                        }),
                    });
                }
                None => return Err("say `person`, `script` or `model:<id>`".into()),
            },
        };
        Ok(Declared { kind, model: None })
    }
}

impl<'a> Who<'a> {
    /// A one-shot caller (`act`) or a `session`: only what `--as` declared is known.
    pub fn declared(driver: &'static str, d: Option<&Declared>, game: Option<&'a Path>) -> Who<'a> {
        Who {
            kind: d.map_or(Kind::Unknown, |d| d.kind),
            driver,
            model: d.and_then(|d| d.model.clone()),
            source: if d.is_some() { "declared" } else { "unknown" },
            reuse: driver == "act",
            game,
            ..Who::default()
        }
    }
}
