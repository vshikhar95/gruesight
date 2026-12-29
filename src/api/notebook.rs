//! `notebook.show` (backend.md §3.6, hux §2.5, §3.3): a notebook's notes, their replace chains and, for a study
//! notebook, the per-session pre/post snapshots. Every note's `fact` is model-written and goes out gated.

use super::Ctx;
use super::envelope::{ApiError, Code, Untrusted, limit, page};
use super::ids::{component, confined, lines, read_text};
use super::policy::{Author, Gated, gate_unrecorded};
use crate::notebook::{self, Entry as Note};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

const DEFAULT_LIMIT: usize = 500;
const MAX_LIMIT: usize = 1000;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShowReq {
    /// `<game>/notebook` (the game's `notebook.jsonl`), `<game>/<file>.jsonl` (another notebook in its runs dir),
    /// or `study:<study>/<file>.jsonl` (`notebooks/` or `run/notebooks/` of the study).
    pub notebook: String,
    /// Every entry, including retracted and replaced ones. Default: the current entries.
    #[serde(default)]
    pub all: bool,
    pub cursor: Option<String>,
    /// Default 500, at most 1000.
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Show {
    pub notebook: String,
    pub entries: Vec<Entry>,
    /// Each replace/retract chain as ids, newest first. Over the whole file, not the page.
    pub chains: Vec<Vec<String>>,
    /// Study notebooks only: the per-session snapshots of this notebook's cell.
    pub snapshots: Vec<Snapshot>,
    /// Lines that did not parse as a note.
    pub bad_lines: usize,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Evidence {
    pub run: String,
    pub tick: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ClaimOut {
    pub key: String,
    pub tenths: i64,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Entry {
    pub id: String,
    /// The note, gated by the data policy of the model that wrote it. SPEC GAP: the note records no writer run,
    /// so the legacy defaults (core §1.8) apply rather than the writer run's own policy (core §2.4).
    pub fact: Gated,
    pub by: String,
    pub created: String,
    pub evidence: Vec<Evidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
    pub retracted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim: Option<ClaimOut>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The model that wrote the note (`model` in the file).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author_model: Option<String>,
    /// The claim checked against its evidence run as of now: `[checked: ok]`, `[contradicted: saw N]`,
    /// `[unchecked]`, `[old build]`, or `[unchecked: why]` when the check could not run.
    pub status_now: String,
    /// From `<notebook>.kinds.jsonl` (the core §6.4 judge). SPEC GAP: no such file exists yet, so `None`.
    pub kind: Option<Kind>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Kind {
    pub kind: Untrusted,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correctness: Option<Untrusted>,
    pub judge_model: Option<String>,
    pub rubric_sha256: Option<String>,
    pub calibrated: Option<bool>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Snapshot {
    pub cell: String,
    pub seed: String,
    /// The session index as written in the file name (`p46`).
    pub idx: String,
    /// Notebook ids (`study:<study>/<file>`), shown with `notebook.show`.
    pub pre: Option<String>,
    pub post: Option<String>,
}

enum Where {
    Game(PathBuf),
    Study {
        study: String,
        dir: PathBuf,
        file: String,
        path: PathBuf,
    },
}

fn resolve(ctx: &Ctx, id: &str) -> Result<Where, ApiError> {
    let usage = || {
        ApiError::usage(
            format!(
                "notebook id {id:?} is not <game>/notebook, <game>/<file>.jsonl or study:<study>/<file>.jsonl"
            ),
            "pass a notebook id as a listing printed it",
        )
    };
    let missing = || {
        ApiError::not_found(
            format!("no notebook {id}"),
            "check the id; notebooks are .jsonl files",
        )
    };
    let file_ok = |f: &str| -> Result<(), ApiError> {
        component(f, "notebook file").map(|_| ()).and_then(|_| {
            if f.ends_with(".jsonl") {
                Ok(())
            } else {
                Err(usage())
            }
        })
    };
    if let Some(rest) = id.strip_prefix("study:") {
        let (study, file) = rest.split_once('/').ok_or_else(usage)?;
        file_ok(file)?;
        let s = ctx.roots.study(study)?;
        let (a, b) = (
            confined(&s.dir, &["notebooks", file])?,
            confined(&s.dir, &["run", "notebooks", file])?,
        );
        return match (a, b) {
            (Some(_), Some(_)) => Err(ApiError::new(
                Code::AmbiguousId,
                format!("{id} exists in notebooks/ and run/notebooks/"),
                "remove or rename one of the two files",
            )),
            (Some(p), None) | (None, Some(p)) => Ok(Where::Study {
                study: s.id,
                dir: s.dir,
                file: file.into(),
                path: p,
            }),
            (None, None) => Err(missing()),
        };
    }
    let (game, file) = id.split_once('/').ok_or_else(usage)?;
    let g = ctx.roots.game(game)?;
    let name = if file == "notebook" {
        notebook::FILE
    } else {
        file_ok(file)?;
        file
    };
    confined(&g.runs_dir, &[name])?
        .map(Where::Game)
        .ok_or_else(missing)
}

/// `(cell, seed, idx, is_pre)` from `<cell>-s<seed>.<idx>.<pre|post>.jsonl`. The cell may contain `-`; the seed
/// starts at the last `-s`.
fn parse_snapshot(name: &str) -> Option<(String, String, String, bool)> {
    let (rest, which) = name.strip_suffix(".jsonl")?.rsplit_once('.')?;
    let pre = match which {
        "pre" => true,
        "post" => false,
        _ => return None,
    };
    let (cs, idx) = rest.rsplit_once('.')?;
    let at = cs.rfind("-s")?;
    (at > 0 && !idx.is_empty()).then(|| (cs[..at].into(), cs[at + 2..].into(), idx.into(), pre))
}

/// The cell a notebook file stands for: a snapshot's cell, a session notebook's (`<cell>-p28`), or its stem
/// (`B-matched`). `none` and `haiku` also match the `A-` and `B-` cells they are the source of.
fn cell_of(file: &str) -> String {
    if let Some((c, ..)) = parse_snapshot(file) {
        return c;
    }
    let stem = file.strip_suffix(".jsonl").unwrap_or(file);
    match stem.rsplit_once("-p") {
        Some((c, n)) if !c.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
            c.into()
        }
        _ => stem.into(),
    }
}

fn snapshots(study: &str, dir: &Path, file: &str) -> Result<Vec<Snapshot>, ApiError> {
    let want = cell_of(file);
    let mut by: BTreeMap<(String, String, String), Snapshot> = BTreeMap::new();
    for sub in ["notebooks", "run/notebooks"] {
        for e in std::fs::read_dir(dir.join(sub))
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some((cell, seed, idx, pre)) = parse_snapshot(&name) else {
                continue;
            };
            if cell != want && !cell.ends_with(&format!("-{want}")) {
                continue;
            }
            let id = Some(format!("study:{study}/{name}"));
            let s = by
                .entry((cell.clone(), seed.clone(), idx.clone()))
                .or_insert(Snapshot {
                    cell,
                    seed,
                    idx,
                    pre: None,
                    post: None,
                });
            if pre { s.pre = id } else { s.post = id }
        }
    }
    Ok(by.into_values().collect())
}

/// `<stem>.kinds.jsonl` beside the notebook: the last line per note id wins.
fn kinds(path: &Path) -> Result<HashMap<String, Kind>, ApiError> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
        return Ok(HashMap::new());
    };
    let kinds = format!(
        "{}.kinds.jsonl",
        name.strip_suffix(".jsonl").unwrap_or(name)
    );
    let Some(p) = confined(dir, &[&kinds])? else {
        return Ok(HashMap::new());
    };
    let text = read_text(&p)?;
    let mut m = HashMap::new();
    for v in lines(&text).filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        let (Some(id), Some(kind)) = (v["id"].as_str(), v["kind"].as_str()) else {
            continue;
        };
        let s = |k: &str| v[k].as_str().map(String::from);
        let correctness = match &v["correctness"] {
            Value::Null => None,
            Value::String(s) => Some(Untrusted(s.clone())),
            other => Some(Untrusted(other.to_string())),
        };
        m.insert(
            id.into(),
            Kind {
                kind: Untrusted(kind.into()),
                correctness,
                judge_model: s("judge_model"),
                rubric_sha256: s("rubric_sha256"),
                calibrated: v["calibrated"].as_bool(),
            },
        );
    }
    Ok(m)
}

fn chains(all: &[Note]) -> Vec<Vec<String>> {
    let replaced: HashSet<&str> = all.iter().filter_map(|e| e.replaces.as_deref()).collect();
    let by_id: HashMap<&str, &Note> = all.iter().map(|e| (e.id.as_str(), e)).collect();
    let mut out = vec![];
    for head in all
        .iter()
        .filter(|e| e.replaces.is_some() && !replaced.contains(e.id.as_str()))
    {
        let (mut chain, mut cur) = (vec![head.id.clone()], head);
        while let Some(prev) = cur.replaces.as_deref() {
            if chain.iter().any(|c| c == prev) {
                break;
            }
            chain.push(prev.into());
            match by_id.get(prev) {
                Some(p) => cur = p,
                None => break,
            }
        }
        out.push(chain);
    }
    out
}

pub fn show(ctx: &Ctx, req: ShowReq) -> Result<Show, ApiError> {
    let limit = limit(req.limit, DEFAULT_LIMIT, MAX_LIMIT)?;
    let loc = resolve(ctx, &req.notebook)?;
    let path = match &loc {
        Where::Game(p) => p,
        Where::Study { path, .. } => path,
    };
    let (all, bad_lines) = notebook::read(path);
    let notes: Vec<Note> = all.iter().map(|(e, _)| e.clone()).collect();
    let kinds = kinds(path)?;
    let status = |e: &Note| -> String {
        if e.claim.is_none() {
            return "[unchecked]".into();
        }
        let runs_dir = match &loc {
            Where::Game(p) => p.parent().map(Path::to_path_buf),
            Where::Study { .. } => e
                .evidence
                .first()
                .and_then(|ev| ctx.roots.run_by_basename(&ev.run))
                .map(|r| r.game.runs_dir),
        };
        match runs_dir {
            None => "[unchecked: evidence run not found]".into(),
            Some(d) => match notebook::check_claim(&d, e) {
                Ok(s) => s.tag().into_string(),
                Err(_) => "[unchecked: the claim could not be checked]".into(), // the error text quotes note fields: never returned
            },
        }
    };
    let shown: Vec<&Note> = if req.all {
        notes.iter().collect()
    } else {
        notebook::current(&all)
            .into_iter()
            .map(|(e, _)| e)
            .collect()
    };
    let (rows, next_cursor) = page(shown, req.cursor.as_deref(), limit, |e| json!(e.id))?;
    let entries = rows
        .into_iter()
        .map(|e| {
            let author = match (&e.model, e.by.as_str()) {
                (Some(m), _) => Author::Model(m),
                (None, "human") => Author::Human,
                _ => Author::Unknown,
            };
            Entry {
                id: e.id.clone(),
                fact: gate_unrecorded(ctx.role, author, e.fact.clone()),
                by: e.by.clone(),
                created: e.created.clone(),
                evidence: e
                    .evidence
                    .iter()
                    .map(|v| Evidence {
                        run: v.run.clone(),
                        tick: v.tick,
                    })
                    .collect(),
                replaces: e.replaces.clone(),
                retracted: e.retracted,
                claim: e.claim.as_ref().map(|c| ClaimOut {
                    key: c.key.clone(),
                    tenths: c.tenths,
                }),
                source: e.source.clone(),
                author_model: e.model.clone(),
                status_now: status(e),
                kind: kinds.get(&e.id).cloned(),
            }
        })
        .collect();
    let snapshots = match &loc {
        Where::Study {
            study, dir, file, ..
        } => snapshots(study, dir, file)?,
        Where::Game(_) => vec![],
    };
    Ok(Show {
        notebook: req.notebook,
        entries,
        chains: chains(&notes),
        snapshots,
        bad_lines,
        next_cursor,
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{ctx, fixtures, ok};
    use super::super::{Role, call};
    use super::*;

    const B: &str = "study:notes-probe-2026-11-28/B-matched.jsonl";

    fn show_b(role: Role, extra: Value) -> Value {
        let mut r = json!({"notebook": B});
        r.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        ok(role, "notebook.show", r)
    }

    #[test]
    fn study_source_notebook() {
        let d = show_b(Role::Owner, json!({}));
        let e = d["entries"].as_array().unwrap();
        assert_eq!(
            e.iter()
                .map(|x| x["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["3eafd94c", "05505607", "febdd934", "f6c5c314", "abda607a"]
        );
        assert_eq!(
            (
                d["bad_lines"].clone(),
                d["chains"].clone(),
                d["next_cursor"].clone()
            ),
            (json!(0), json!([]), Value::Null)
        );
        // owner sees the fact, labelled unknown (these notes predate `model`)
        assert_eq!(e[0]["fact"]["author_unknown"], true);
        assert!(
            e[0]["fact"]["text"]
                .as_str()
                .unwrap()
                .starts_with("1-1: full jump = hold right+jump")
        );
        assert_eq!(
            (
                e[0]["claim"]["key"].as_str().unwrap(),
                e[0]["claim"]["tenths"].as_i64().unwrap()
            ),
            ("full_jump_rise", 48)
        );
        assert_eq!(
            e[0]["evidence"],
            json!([{"run": "20261127T192339Z-s1-cyc1s", "tick": 2310}])
        );
        assert_eq!(e[0]["status_now"], "[unchecked: evidence run not found]");
        assert_eq!(e[1]["status_now"], "[unchecked]");
        assert!(e.iter().all(|x| x["kind"].is_null()
            && x["retracted"] == false
            && x.get("replaces").is_none()));
        // the operator gets no text for a note whose author model isn't recorded
        let o = show_b(Role::Operator, json!({}));
        assert!(o["entries"][0]["fact"].get("text").is_none());
        assert_eq!(o["entries"][0]["fact"]["author_unknown"], true);
    }

    #[test]
    fn snapshots_of_a_cell() {
        let d = show_b(Role::Owner, json!({}));
        let s = d["snapshots"].as_array().unwrap();
        assert_eq!(s.len(), 8);
        assert!(s.iter().all(|x| x["cell"] == "B-matched"
            && x["seed"] == "probe"
            && x["pre"].is_string()
            && x["post"].is_string()));
        let p46 = s.iter().find(|x| x["idx"] == "p46").unwrap();
        assert_eq!(
            p46["pre"],
            "study:notes-probe-2026-11-28/B-matched-sprobe.p46.pre.jsonl"
        );
        // a snapshot is itself a notebook, and lists its cell's snapshots
        let snap = ok(
            Role::Owner,
            "notebook.show",
            json!({"notebook": p46["post"]}),
        );
        assert_eq!(snap["entries"].as_array().unwrap().len(), 5);
        assert_eq!(snap["snapshots"].as_array().unwrap().len(), 8);
        // `none` is the source of both A-none and B-none
        let n = ok(
            Role::Owner,
            "notebook.show",
            json!({"notebook": "study:notes-probe-2026-11-28/none.jsonl"}),
        );
        assert_eq!(
            (
                n["entries"].clone(),
                n["snapshots"].as_array().unwrap().len()
            ),
            (json!([]), 16)
        );
        assert_eq!(
            parse_snapshot("A-haiku-sprobe.p47.pre.jsonl"),
            Some(("A-haiku".into(), "probe".into(), "p47".into(), true))
        );
        assert_eq!(parse_snapshot("B-matched-p28.jsonl"), None);
        assert_eq!(cell_of("B-matched-p28.jsonl"), "B-matched");
    }

    #[test]
    fn game_notebooks_and_paging() {
        let d = ok(
            Role::Owner,
            "notebook.show",
            json!({"notebook": "mari0/notebook.smoke.jsonl"}),
        );
        assert_eq!(d["entries"].as_array().unwrap().len(), 1);
        assert_eq!(d["entries"][0]["id"], "0bf528b0");
        assert_eq!(d["snapshots"], json!([]));
        let p1 = show_b(Role::Owner, json!({"limit": 2}));
        assert_eq!(p1["entries"].as_array().unwrap().len(), 2);
        let c = p1["next_cursor"].as_str().unwrap();
        let p2 = show_b(Role::Owner, json!({"limit": 2, "cursor": c}));
        assert_eq!(p2["entries"][0]["id"], "febdd934");
        for bad in [
            json!({"limit": 0}),
            json!({"limit": 1001}),
            json!({"cursor": "zz"}),
        ] {
            let mut r = json!({"notebook": B});
            r.as_object_mut()
                .unwrap()
                .extend(bad.as_object().unwrap().clone());
            assert_eq!(
                call(&ctx(Role::Owner), "notebook.show", r)
                    .error
                    .unwrap()
                    .code,
                Code::Usage
            );
        }
    }

    #[test]
    fn ids_are_confined() {
        let code = |id: &str| {
            call(&ctx(Role::Owner), "notebook.show", json!({"notebook": id}))
                .error
                .unwrap()
                .code
        };
        assert_eq!(code("mari0/notebook"), Code::NotFound);
        assert_eq!(code("mari0/nope.jsonl"), Code::NotFound);
        assert_eq!(
            code("study:notes-probe-2026-11-28/nope.jsonl"),
            Code::NotFound
        );
        for bad in [
            "mari0/../x.jsonl",
            "mari0/x.txt",
            "study:notes-probe-2026-11-28/../plan.tsv",
            "study:notes-probe-2026-11-28/a/b.jsonl",
            "notebook",
            "study:x",
            "mari0/.hidden.jsonl",
        ] {
            assert_eq!(code(bad), Code::Usage, "{bad}");
        }
        assert_eq!(code("nogame/notebook"), Code::NotFound);
    }

    /// A scratch game and study with replace chains, a model-written note, a bad line, a kinds file and a
    /// duplicate notebook name in both study dirs.
    #[test]
    fn chains_models_kinds_and_ambiguity() {
        let root = std::env::temp_dir().join(format!("pt-api-nb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (g, s) = (root.join("g"), root.join("s1"));
        std::fs::create_dir_all(g.join("runs")).unwrap();
        std::fs::create_dir_all(s.join("notebooks")).unwrap();
        std::fs::create_dir_all(s.join("run/notebooks")).unwrap();
        std::fs::write(
            g.join("playtrace.toml"),
            std::fs::read_to_string(fixtures().join("mari0/playtrace.toml")).unwrap(),
        )
        .unwrap();
        let note = |id: &str, fact: &str, extra: &str| {
            format!(
                "{{\"id\":\"{id}\",\"fact\":\"{fact}\",\"evidence\":[],\"by\":\"agent\",\"created\":\"t\",\"build\":null,\"writer\":{{\"mode\":\"blind\",\"strict\":false,\"facts\":[]}}{extra}}}\n"
            )
        };
        let text = [
            note("a", "one", ""),
            note(
                "b",
                "two",
                ",\"replaces\":\"a\",\"model\":\"claude-haiku-5-5\",\"source\":\"reflect\"",
            ),
            note("c", "three", ",\"replaces\":\"b\""),
            note("d", "gone", ",\"retracted\":true,\"replaces\":\"zz\""),
            "not json\n".into(),
            note("e", "five", ""),
        ]
        .concat();
        std::fs::write(g.join("runs/notebook.jsonl"), &text).unwrap();
        std::fs::write(g.join("runs/notebook.kinds.jsonl"), "{\"id\":\"e\",\"kind\":\"place\",\"correctness\":\"right\",\"judge_model\":\"j\",\"rubric_sha256\":\"ab\",\"calibrated\":false}\n").unwrap();
        std::fs::write(s.join("notebooks/x.jsonl"), &text).unwrap();
        std::fs::write(s.join("run/notebooks/x.jsonl"), &text).unwrap();
        let c = Ctx {
            role: Role::Operator,
            roots: super::super::Roots::new(&[g], &[s]),
        };
        let d = serde_json::to_value(
            show(
                &c,
                ShowReq {
                    notebook: "g/notebook".into(),
                    all: false,
                    cursor: None,
                    limit: None,
                },
            )
            .unwrap(),
        )
        .unwrap();
        // current drops a (replaced), b (replaced), d (retracted)
        assert_eq!(
            d["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["c", "e"]
        );
        assert_eq!(
            (d["bad_lines"].clone(), d["chains"].clone()),
            (json!(1), json!([["c", "b", "a"], ["d", "zz"]]))
        );
        assert_eq!(d["entries"][1]["kind"]["kind"], "place");
        assert_eq!(d["entries"][1]["kind"]["calibrated"], false);
        let all = serde_json::to_value(
            show(
                &c,
                ShowReq {
                    notebook: "g/notebook".into(),
                    all: true,
                    cursor: None,
                    limit: None,
                },
            )
            .unwrap(),
        )
        .unwrap();
        let e = all["entries"].as_array().unwrap();
        assert_eq!(e.len(), 5);
        // b: a model is recorded but not the note's writer run, so the operator can't check its policy: hidden
        assert_eq!(e[1]["fact"]["hidden_reason"], json!("operator: the note's writer run isn't recorded, so its data policy can't be checked"));
        assert_eq!(
            (
                e[1]["fact"]["author"].clone(),
                e[1]["author_model"].clone(),
                e[1]["source"].clone(),
                e[1]["replaces"].clone()
            ),
            (
                json!("claude-haiku-5-5"),
                json!("claude-haiku-5-5"),
                json!("reflect"),
                json!("a")
            )
        );
        assert_eq!(
            (
                e[3]["retracted"].clone(),
                e[0]["fact"].get("text").is_none()
            ),
            (json!(true), true)
        );
        let amb = show(
            &c,
            ShowReq {
                notebook: "study:s1/x.jsonl".into(),
                all: false,
                cursor: None,
                limit: None,
            },
        )
        .unwrap_err();
        assert_eq!(amb.code, Code::AmbiguousId);
        let _ = std::fs::remove_dir_all(&root);
    }
}
