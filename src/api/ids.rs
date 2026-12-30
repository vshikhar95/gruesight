//! Ids, the registry of roots, roles and path building (backend.md §1, §2). Every path is root + validated
//! components, canonicalized and confined under its root with the core's `settings::confine`. Nothing is ever
//! built from a path in a request.

use super::envelope::{ApiError, Code};
use crate::config::Game;
use crate::settings::confine;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The roles that may call the api (§1). Player and writer roles have no entry here, so they can't be named.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    Operator,
}

impl Role {
    /// Fail closed (§7.2): an explicit `--role owner|operator` or nothing; and when `PLAYTRACE_ROLE` is set
    /// (the relay sets `player`), it must name the same role, so a player can't pass `--role owner`.
    #[allow(dead_code)] // ponytail: `--role` parsing arrives with the `api` CLI (B5); tested
    pub fn resolve(flag: Option<&str>, env: Option<&str>) -> Result<Role, ApiError> {
        let refuse = |m: String| {
            Err(ApiError::new(
                Code::NotInRole,
                m,
                "the api is for the owner and the operator; pass --role owner or --role operator",
            ))
        };
        let role = match flag {
            Some("owner") => Role::Owner,
            Some("operator") => Role::Operator,
            Some(other) => return refuse(format!("role {other:?} may not use the api")),
            None => return refuse("no role given".into()),
        };
        match env.filter(|e| !e.is_empty()) {
            Some(e) if e != flag.unwrap_or_default() => {
                refuse(format!("PLAYTRACE_ROLE={e} may not use the api"))
            }
            _ => Ok(role),
        }
    }
}

/// One id component: what `notebook::valid_run_id` accepts (exactly one normal path component), restricted to
/// `[A-Za-z0-9._-]`, not starting with `.`, at most 128 bytes. The spec's run-id regex
/// (`\d{8}T\d{6}Z-s\d+…`) is not used: ledgers point at runs such as `probe-ckB-p01` (a spec gap, reported).
pub fn component<'a>(s: &'a str, what: &str) -> Result<&'a str, ApiError> {
    let ok = !s.is_empty()
        && s.len() <= 128
        && !s.starts_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        && crate::notebook::valid_run_id(s);
    if ok {
        Ok(s)
    } else {
        Err(ApiError::usage(
            format!("{what} {s:?} is not a valid id"),
            format!("pass the {what} id as a listing printed it"),
        ))
    }
}

/// `root/rel...`, canonicalized, which must stay under `root`. `Ok(None)` when it doesn't exist.
pub fn confined(root: &Path, rel: &[&str]) -> Result<Option<PathBuf>, ApiError> {
    let p = rel.iter().fold(root.to_path_buf(), |p, c| p.join(c));
    if !p.exists() && p.symlink_metadata().is_err() {
        return Ok(None);
    }
    match confine(&p, &[root], "file") {
        Ok(c) if c.exists() => Ok(Some(c)),
        Ok(_) => Ok(None), // a dangling symlink inside the root
        Err(_) => Err(ApiError::new(
            Code::PathOutsideRoot,
            format!("{} resolves outside its root", rel.join("/")),
            "remove the link, or point it inside the root",
        )),
    }
}

/// Path relative to `root`, for responses (never absolute, §2).
pub fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .map(|r| r.display().to_string())
        .unwrap_or_else(|_| crate::api::envelope::strip_paths(&p.display().to_string()))
}

#[derive(Debug, Clone)]
pub struct GameRef {
    pub id: String,
    /// Canonical.
    pub dir: PathBuf,
    /// Canonical.
    pub runs_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct RunRef {
    pub game: GameRef,
    /// The run dir name.
    pub name: String,
    /// Canonical, under `game.runs_dir`.
    pub dir: PathBuf,
}

impl RunRef {
    /// `game/run`.
    pub fn id(&self) -> String {
        format!("{}/{}", self.game.id, self.name)
    }
    /// A file inside the run, confined to the run dir (a symlink planted in a run can't leave it).
    pub fn file(&self, rel: &str) -> Result<Option<PathBuf>, ApiError> {
        confined(&self.dir, &rel.split('/').collect::<Vec<_>>())
    }
    /// The file's text, `None` when absent. Read once, up to the length at open (§8.1).
    pub fn read(&self, rel: &str) -> Result<Option<String>, ApiError> {
        match self.file(rel)? {
            None => Ok(None),
            Some(p) => read_text(&p).map(Some),
        }
    }
}

/// One fd, read up to its fstat length; a trailing partial line of a JSONL file being appended is dropped by
/// the line readers (§8.1).
pub fn read_text(p: &Path) -> Result<String, ApiError> {
    use std::io::Read;
    let f = std::fs::File::open(p).map_err(ApiError::internal)?;
    let len = f.metadata().map_err(ApiError::internal)?.len();
    let mut buf = Vec::with_capacity(len as usize);
    f.take(len)
        .read_to_end(&mut buf)
        .map_err(ApiError::internal)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// `(physical line number, line)` of the non-blank lines. A last line without `\n` is kept only when it is
/// complete JSON: a half-written append is dropped, the last record of a finished file is not (§8.1).
pub fn numbered(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let partial = !text.is_empty() && !text.ends_with('\n');
    let n = text.lines().count();
    text.lines()
        .enumerate()
        .filter(move |(i, l)| {
            !(l.trim().is_empty()
                || partial
                    && i + 1 == n
                    && serde_json::from_str::<serde::de::IgnoredAny>(l).is_err())
        })
        .map(|(i, l)| (i + 1, l))
}

/// The non-blank complete lines (see `numbered`).
pub fn lines(text: &str) -> impl Iterator<Item = &str> {
    numbered(text).map(|(_, l)| l)
}

#[derive(Debug, Clone)]
pub struct StudyRef {
    pub id: String,
    /// Canonical.
    pub dir: PathBuf,
}

/// The registry (§2): games and studies by id. Duplicate basenames are kept as `ambiguous_id`.
/// ponytail: only the in-process constructor (`view`, tests). The `roots.toml` loader for `serve` and MCP
/// comes with its first caller (B5/B7), with owner-uid, parent-dir-mode and unresolved-entry checks.
#[derive(Debug, Clone, Default)]
pub struct Roots {
    games: BTreeMap<String, Vec<PathBuf>>,
    studies: BTreeMap<String, Vec<PathBuf>>,
}

impl Roots {
    /// From dirs given in-process (the `view` resolver, tests).
    pub fn new(games: &[PathBuf], studies: &[PathBuf]) -> Roots {
        let mut r = Roots::default();
        for (dirs, map) in [(games, &mut r.games), (studies, &mut r.studies)] {
            for d in dirs {
                if let (Ok(c), Some(name)) =
                    (d.canonicalize(), d.file_name().and_then(|n| n.to_str()))
                {
                    let v = map.entry(name.to_string()).or_default();
                    if !v.contains(&c) {
                        v.push(c);
                    }
                }
            }
        }
        r
    }

    #[allow(dead_code)] // ponytail: games.list (later)
    pub fn game_ids(&self) -> Vec<String> {
        self.games.keys().cloned().collect()
    }
    #[allow(dead_code)] // ponytail: studies.list (later)
    pub fn study_ids(&self) -> Vec<String> {
        self.studies.keys().cloned().collect()
    }

    fn one(
        map: &BTreeMap<String, Vec<PathBuf>>,
        id: &str,
        what: &str,
        list: &str,
    ) -> Result<PathBuf, ApiError> {
        match map.get(component(id, what)?).map(Vec::as_slice) {
            Some([one]) => Ok(one.clone()),
            Some(_) => Err(ApiError::new(
                Code::AmbiguousId,
                format!("{what} {id:?} names more than one registered dir"),
                "register only one of them in roots.toml",
            )),
            None => Err(ApiError::not_found(
                format!("no {what} {id}"),
                format!("list them with {list}"),
            )),
        }
    }

    pub fn game(&self, id: &str) -> Result<GameRef, ApiError> {
        let dir = Roots::one(&self.games, id, "game", "games.list")?;
        let g = Game::load(&dir).map_err(|e| {
            ApiError::new(
                Code::ConfigInvalid,
                format!(
                    "{id}/playtrace.toml: {}",
                    crate::api::envelope::strip_paths(&format!("{e:#}"))
                ),
                "fix the game's playtrace.toml",
            )
        })?;
        let runs_dir = g.runs_dir().canonicalize().map_err(|_| {
            ApiError::not_found(format!("game {id} has no runs dir"), "run a game first")
        })?;
        Ok(GameRef {
            id: id.into(),
            dir,
            runs_dir,
        })
    }

    /// `game/run`. The dir must hold a `trace.jsonl`.
    pub fn run(&self, id: &str) -> Result<RunRef, ApiError> {
        let (g, r) = id.split_once('/').ok_or_else(|| {
            ApiError::usage(
                format!("run id {id:?} is not game/run"),
                "pass a run id as runs.list printed it",
            )
        })?;
        let game = self.game(g)?;
        self.run_in(&game, r)
    }

    pub fn run_in(&self, game: &GameRef, name: &str) -> Result<RunRef, ApiError> {
        let missing = || {
            ApiError::not_found(
                format!("no run {}/{name}", game.id),
                format!("list runs with runs.list {{\"game\": \"{}\"}}", game.id),
            )
        };
        let dir = confined(&game.runs_dir, &[component(name, "run")?])?.ok_or_else(missing)?;
        if !dir.join(crate::run::TRACE).is_file() {
            return Err(missing());
        }
        Ok(RunRef {
            game: game.clone(),
            name: name.into(),
            dir,
        })
    }

    pub fn study(&self, id: &str) -> Result<StudyRef, ApiError> {
        Ok(StudyRef {
            id: id.into(),
            dir: Roots::one(&self.studies, id, "study", "studies.list")?,
        })
    }

    /// A run named by a ledger's absolute path (§3.5). The registered game named like the path's `<game>/runs/<run>`
    /// grandparent wins if it has the run; else the run is accepted only when exactly one registered game has a
    /// dir of that name, so a name two games share is never guessed.
    pub fn run_by_basename(&self, path: &str) -> Option<RunRef> {
        let p = Path::new(path);
        let name = p.file_name()?.to_str()?;
        let game = p
            .parent()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .and_then(|g| g.to_str());
        if let Some(r) = game
            .filter(|g| self.games.contains_key(*g))
            .and_then(|g| self.game(g).ok())
            .and_then(|g| self.run_in(&g, name).ok())
        {
            return Some(r);
        }
        let mut hits = self
            .games
            .keys()
            .filter_map(|g| self.game(g).ok())
            .filter_map(|g| self.run_in(&g, name).ok());
        let first = hits.next()?;
        hits.next().is_none().then_some(first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_fail_closed() {
        assert_eq!(Role::resolve(Some("owner"), None).unwrap(), Role::Owner);
        assert_eq!(
            Role::resolve(Some("operator"), Some("operator")).unwrap(),
            Role::Operator
        );
        for (flag, env) in [
            (None, None),
            (Some("player"), None),
            (Some("owner"), Some("player")),
            (Some("owner"), Some("operator")),
            (Some("writer"), Some("writer")),
            (None, Some("owner")),
        ] {
            assert_eq!(
                Role::resolve(flag, env).unwrap_err().code,
                Code::NotInRole,
                "{flag:?} {env:?}"
            );
        }
    }

    #[test]
    fn components() {
        for ok in ["20261125T055337Z-s0", "probe-ckB-p01", "notebook.jsonl"] {
            component(ok, "x").unwrap();
        }
        for bad in [
            "", "..", ".", "../x", "/abs", "a/b", ".hidden", "a b", "a\\b", "x\0", "a:b",
        ] {
            assert_eq!(
                component(bad, "x").unwrap_err().code,
                Code::Usage,
                "{bad:?}"
            );
        }
    }

    #[test]
    fn confined_refuses_escapes() {
        let root = std::env::temp_dir().join(format!("pt-api-confine-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("in")).unwrap();
        std::fs::write(root.join("in/ok.txt"), "x").unwrap();
        std::fs::write(root.join("secret.txt"), "s").unwrap();
        std::os::unix::fs::symlink(root.join("secret.txt"), root.join("in/out")).unwrap();
        std::os::unix::fs::symlink(root.join("in/ok.txt"), root.join("in/inside")).unwrap();
        let inr = root.join("in");
        assert!(confined(&inr, &["ok.txt"]).unwrap().is_some());
        assert!(confined(&inr, &["inside"]).unwrap().is_some());
        assert!(confined(&inr, &["nope"]).unwrap().is_none());
        assert_eq!(
            confined(&inr, &["out"]).unwrap_err().code,
            Code::PathOutsideRoot
        );
        assert_eq!(
            confined(&inr, &["..", "secret.txt"]).unwrap_err().code,
            Code::PathOutsideRoot
        );
        assert_eq!(
            confined(&inr, &[root.join("secret.txt").to_str().unwrap()])
                .unwrap_err()
                .code,
            Code::PathOutsideRoot
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn partial_last_line_is_ignored() {
        assert_eq!(
            lines("{\"a\":1}\n\n{\"b\":2}\n{\"c\"").collect::<Vec<_>>(),
            vec!["{\"a\":1}", "{\"b\":2}"]
        );
        assert_eq!(
            numbered("{\"a\":1}\n\n{\"b\":2}").collect::<Vec<_>>(),
            vec![(1, "{\"a\":1}"), (3, "{\"b\":2}")],
            "a complete last record is kept"
        );
    }
}
