//! `study.show` (backend.md §3.5, hux §2.6): a study's strata, cells, per-run values, verbatim results, spend and
//! state, read from `plan.tsv`, the ledger, `probe-rows.json` and the report beside the study dir. The backend
//! never computes a statistic a study script defines: it counts, sums costs and passes the script's rows through.

use super::Ctx;
use super::envelope::{ApiError, Untrusted, UntrustedJson};
use super::ids::{Roots, confined, lines, read_text, rel};
use super::rules;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShowReq {
    pub study: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Show {
    pub study: String,
    /// The parsed `study.toml`. SPEC GAP: no study has one yet (core §1.8 is not built), so this is always
    /// `None` and `legacy` is true.
    pub manifest: Option<UntrustedJson>,
    pub legacy: bool,
    /// `legacy-ledger` (plan.tsv + ledger.jsonl files) or `sealed-experiment` (rows in the workspace database,
    /// `sealed::show`).
    pub source: String,
    /// The game the runs belong to, for a sealed experiment.
    pub game: Option<String>,
    /// A sealed experiment's seal; `None` for a legacy ledger.
    pub seal: Option<Seal>,
    /// Which ledger schema was read: `relay` (`study, arm, seed, k, run, parent_run, parent_tick, wall_end,
    /// cost, status, ...`), `legacy-cid` (`arm, cid, run, cost, cost_src, models, status, ingest_rc, replay_rc`,
    /// from older `ledger-*.jsonl` files), `relay+legacy-cid` when both are present, or `none`.
    pub ledger_format: String,
    /// The doc the report names (`docs/<name>.md`), as the report gives it. Never opened.
    pub prereg_path: Option<String>,
    pub strata: Vec<Stratum>,
    pub cells: Vec<Cell>,
    /// Study files, verbatim: `probe-analysis.txt`, `table-*.md` and the report. `name` is relative to the study
    /// dir; the report (which sits beside the dir) is named by its file name.
    pub results: Vec<ResultFile>,
    pub spend: Spend,
    pub state: State,
    /// Things to doubt in the numbers above, e.g. a cell with more ok rows than planned sessions. The envelope
    /// mirrors them.
    pub warnings: Vec<String>,
}

/// The experiment's latest seal event and whether `records.jsonl` still matches it. The Rust side never
/// recomputes the canonical records (the Python `export` writes them), so without that file the seal is not re-verified.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Seal {
    pub sealed: bool,
    pub at: String,
    pub records_sha256: Option<String>,
    /// `verified`, `mismatch` or `not_reverified`.
    pub verification: String,
    /// The line to show: `verified ✓`, a mismatch notice, or `sealed at <at>, records not re-verified (no records.jsonl export)`.
    pub label: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Stratum {
    /// The checkpoint run's basename.
    pub id: String,
    /// `game/run` when the run is in a registered game, else its basename.
    pub ckrun: String,
    pub resolved: bool,
    pub cktick: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Cell {
    pub arm: String,
    /// A stratum id. Cells are never pooled across strata.
    pub stratum: String,
    pub n_planned: u64,
    /// Ledger rows with `status == "ok"`.
    pub n_ok: u64,
    /// Rows with any other status, counted by status.
    pub invalid_by_kind: BTreeMap<String, u64>,
    /// Sum of the ledger `cost` of this cell's rows, each rounded to 8 decimal places; rows without one add nothing (see `spend`).
    pub cost_usd: f64,
    pub per_run: Vec<PerRun>,
    /// SPEC GAP: pre/post notes by kind need the judge (core §6.4); always `None`.
    pub notes_by_kind: Option<UntrustedJson>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PerRun {
    /// `game/run` when resolved, else the ledger path's basename.
    pub run: String,
    pub k: Option<u64>,
    pub resolved: bool,
    /// The `probe-rows.json` object of this arm and k (and, when the row names a `run`, this run's basename),
    /// verbatim. `None` when the study has no such row, or when more than one row fits (never a guess).
    pub values: Option<UntrustedJson>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ResultFile {
    pub name: String,
    pub text: Untrusted,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Spend {
    pub total_usd: f64,
    /// SPEC GAP: no cap is recorded anywhere yet (the manifest's `[budget]` is not built).
    pub cap_usd: Option<f64>,
    /// SPEC GAP: as `cap_usd`.
    pub stop_at: Option<f64>,
    /// Ledger rows with no `cost`.
    pub rows_missing_cost: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct State {
    /// `planned` (no rows), `done` (rows == plan rows) or `stopped` (some rows, fewer than planned). Without a
    /// supervisor `running` can't be known, so a study that is still being written reads `stopped`.
    pub status: String,
    pub sessions_done: u64,
    pub sessions_total: u64,
    /// The largest `wall_end` in the ledger (`None` for the legacy format, which has none).
    pub last_row_at: Option<String>,
}

fn basename(p: &str) -> &str {
    Path::new(p)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(p)
}

/// `name` in the study dir or in its `run/` subdir.
fn find(dir: &Path, name: &str) -> Result<Option<PathBuf>, ApiError> {
    for sub in [&[name][..], &["run", name][..]] {
        if let Some(p) = confined(dir, sub)? {
            return Ok(Some(p));
        }
    }
    Ok(None)
}

/// Files of the study dir and `run/` whose name satisfies `ok`, sorted by name.
fn list(dir: &Path, ok: impl Fn(&str) -> bool) -> Result<Vec<(String, PathBuf)>, ApiError> {
    let mut v = vec![];
    for sub in ["", "run"] {
        let d = if sub.is_empty() {
            dir.to_path_buf()
        } else {
            dir.join(sub)
        };
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if ok(&name) && e.path().is_file() {
                let comps: Vec<&str> = if sub.is_empty() {
                    vec![&name]
                } else {
                    vec![sub, &name]
                };
                if let Some(p) = confined(dir, &comps)? {
                    v.push((comps.join("/"), p));
                }
            }
        }
    }
    v.sort();
    Ok(v)
}

struct PlanRow {
    cell: String,
    ckrun: String,
    cktick: u64,
}

/// `plan.tsv`: a `#` header naming the columns (`# idx cell ckrun cktick nbsrc   (order: ...)`), then one tab
/// separated row per session. Without a usable header the order is idx, cell, ckrun, cktick.
fn plan(dir: &Path) -> Result<Vec<PlanRow>, ApiError> {
    let Some(p) = find(dir, "plan.tsv")? else {
        return Ok(vec![]);
    };
    let text = read_text(&p)?;
    let mut cols: Vec<String> = ["idx", "cell", "ckrun", "cktick"]
        .map(String::from)
        .to_vec();
    let mut rows = vec![];
    for l in lines(&text) {
        if let Some(h) = l.strip_prefix('#') {
            let names: Vec<String> = h
                .split_whitespace()
                .take_while(|w| !w.starts_with('('))
                .map(String::from)
                .collect();
            if ["cell", "ckrun", "cktick"]
                .iter()
                .all(|c| names.iter().any(|n| n == c))
            {
                cols = names;
            }
            continue;
        }
        let f: Vec<&str> = l.split('\t').collect();
        let get = |c: &str| {
            cols.iter()
                .position(|n| n == c)
                .and_then(|i| f.get(i).copied())
        };
        if let (Some(cell), Some(ckrun)) = (get("cell"), get("ckrun")) {
            rows.push(PlanRow {
                cell: cell.into(),
                ckrun: ckrun.into(),
                cktick: get("cktick").and_then(|t| t.parse().ok()).unwrap_or(0),
            });
        }
    }
    Ok(rows)
}

/// All ledger rows and the format read. `ledger.jsonl` (study dir or `run/`) wins; else every `ledger-*.jsonl`.
fn ledger(dir: &Path) -> Result<(Vec<Value>, String), ApiError> {
    let files: Vec<PathBuf> = match find(dir, "ledger.jsonl")? {
        Some(p) => vec![p],
        None => list(dir, |n| n.starts_with("ledger-") && n.ends_with(".jsonl"))?
            .into_iter()
            .map(|(_, p)| p)
            .collect(),
    };
    let mut rows = vec![];
    for f in files {
        let text = read_text(&f)?;
        rows.extend(
            lines(&text)
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .filter(Value::is_object),
        );
    }
    let (legacy, relay) = (
        rows.iter().any(|r| r.get("cid").is_some()),
        rows.iter().any(|r| r.get("cid").is_none()),
    );
    let fmt = match (relay, legacy) {
        (true, true) => "relay+legacy-cid",
        (true, false) => "relay",
        (false, true) => "legacy-cid",
        _ => "none",
    };
    Ok((rows, fmt.into()))
}

/// The first `docs/<name>.md` the report mentions, with any directories before `docs/` and without leading
/// `./` or `../`.
fn prereg(report: &str) -> Option<String> {
    let at = report.find("docs/")?;
    let path_char = |c: char| c.is_ascii_alphanumeric() || "._-/".contains(c);
    let start = report[..at]
        .rfind(|c: char| !path_char(c))
        .map_or(0, |i| i + 1);
    let tail = &report[at..];
    let end = tail.find(|c: char| !path_char(c)).unwrap_or(tail.len());
    let path = report[start..at].to_string() + &tail[..end];
    let path = path.trim_end_matches('.');
    let mut segs: Vec<&str> = path.split('/').collect();
    while segs
        .first()
        .is_some_and(|s| *s == "." || *s == ".." || s.is_empty())
    {
        segs.remove(0);
    }
    path.ends_with(".md").then(|| segs.join("/"))
}

fn run_id(roots: &Roots, p: &str) -> (String, bool) {
    match roots.run_by_basename(p) {
        Some(r) => (r.id(), true),
        None => (basename(p).to_string(), false),
    }
}

pub fn show(ctx: &Ctx, req: ShowReq) -> Result<Show, ApiError> {
    let study = ctx.roots.study(&req.study)?;
    let dir = &study.dir;
    let plan = plan(dir)?;
    let (rows, ledger_format) = ledger(dir)?;

    // strata: one per distinct ckrun basename, first plan row's tick.
    let mut strata: Vec<Stratum> = vec![];
    for p in &plan {
        let id = basename(&p.ckrun).to_string();
        if !strata.iter().any(|s| s.id == id) {
            let (ckrun, resolved) = run_id(&ctx.roots, &p.ckrun);
            strata.push(Stratum {
                id,
                ckrun,
                resolved,
                cktick: p.cktick,
            });
        }
    }
    let stratum_of_arm = |arm: &str| {
        plan.iter()
            .find(|p| p.cell == arm)
            .map(|p| basename(&p.ckrun).to_string())
    };

    // probe-rows.json (the study script's per-run values), by (arm, k).
    let values: Vec<Value> = match find(dir, "probe-rows.json")? {
        Some(p) => serde_json::from_str(&read_text(&p)?).unwrap_or_default(),
        None => vec![],
    };

    let mut cells: BTreeMap<(String, String), Cell> = BTreeMap::new();
    let new_cell = |arm: &str, stratum: &str| Cell {
        arm: arm.into(),
        stratum: stratum.into(),
        n_planned: 0,
        n_ok: 0,
        invalid_by_kind: BTreeMap::new(),
        cost_usd: 0.0,
        per_run: vec![],
        notes_by_kind: None,
    };
    for p in &plan {
        let st = basename(&p.ckrun);
        cells
            .entry((p.cell.clone(), st.into()))
            .or_insert_with(|| new_cell(&p.cell, st))
            .n_planned += 1;
    }
    let (mut total, mut missing, mut last) = (0i64, 0u64, None::<String>);
    let mut cell_units: BTreeMap<(String, String), i64> = BTreeMap::new();
    for r in &rows {
        let arm = r["arm"].as_str().unwrap_or("").to_string();
        let st = r["parent_run"]
            .as_str()
            .map(|p| basename(p).to_string())
            .or_else(|| stratum_of_arm(&arm))
            .unwrap_or_default();
        let c = cells
            .entry((arm.clone(), st.clone()))
            .or_insert_with(|| new_cell(&arm, &st));
        // A legacy-cid row has no `status`; both return codes 0 means it ran clean but was never labelled.
        let unlabelled = r.get("ingest_rc").and_then(Value::as_i64) == Some(0)
            && r.get("replay_rc").and_then(Value::as_i64) == Some(0);
        match r["status"].as_str() {
            Some("ok") => c.n_ok += 1,
            s => {
                *c.invalid_by_kind
                    .entry(
                        s.unwrap_or(if unlabelled {
                            "unlabelled"
                        } else {
                            "missing_status"
                        })
                        .into(),
                    )
                    .or_default() += 1
            }
        }
        match r["cost"].as_f64() {
            Some(x) => {
                *cell_units.entry((arm.clone(), st.clone())).or_default() += rules::units(x);
                total += rules::units(x);
            }
            None => missing += 1,
        }
        if let Some(w) = r["wall_end"]
            .as_str()
            .filter(|w| last.as_deref().is_none_or(|l| *w > l))
        {
            last = Some(w.into());
        }
        let k = r["k"].as_u64();
        let (run, resolved) = run_id(&ctx.roots, r["run"].as_str().unwrap_or(""));
        let fits: Vec<&Value> = k
            .map(|k| {
                values
                    .iter()
                    .filter(|v| {
                        v["arm"].as_str() == Some(&arm)
                            && v["k"].as_u64() == Some(k)
                            && v["run"].as_str().is_none_or(|vr| {
                                basename(vr) == basename(r["run"].as_str().unwrap_or(""))
                            })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let v = if let [one] = fits[..] {
            Some(one)
        } else {
            None
        };
        c.per_run.push(PerRun {
            run,
            k,
            resolved,
            values: v.cloned().map(UntrustedJson),
        });
    }
    for (k, u) in cell_units {
        cells.get_mut(&k).expect("a cell with cost exists").cost_usd = rules::usd(u);
    }
    let mut cells: Vec<Cell> = cells.into_values().collect();
    let warnings = if plan.is_empty() {
        vec![]
    } else {
        cells
            .iter()
            .filter(|c| c.n_ok > c.n_planned)
            .map(|c| {
                format!(
                    "cell {} in stratum {}: {} ok rows but {} planned sessions",
                    c.arm, c.stratum, c.n_ok, c.n_planned
                )
            })
            .collect()
    };
    for c in &mut cells {
        c.per_run.sort_by_key(|r| r.k);
    }

    // results: verbatim study files, then the report beside the dir.
    let mut results = vec![];
    for (name, p) in list(dir, |n| {
        n == "probe-analysis.txt" || (n.starts_with("table-") && n.ends_with(".md"))
    })? {
        results.push(ResultFile {
            name,
            text: Untrusted(read_text(&p)?),
        });
    }
    let report_name = format!("{}.md", study.id);
    let mut prereg_path = None;
    let report = match dir.parent() {
        Some(parent) => confined(parent, &[&report_name])?.map(|p| (parent, p)),
        None => None,
    };
    if let Some((parent, p)) = report {
        let text = read_text(&p)?;
        prereg_path = prereg(&text);
        results.push(ResultFile {
            name: rel(parent, &p),
            text: Untrusted(text),
        });
    }

    let (done, planned) = (rows.len() as u64, plan.len() as u64);
    let total_sessions = if planned > 0 { planned } else { done };
    let status = match (done, total_sessions) {
        (0, _) => "planned",
        (d, t) if d >= t => "done",
        _ => "stopped",
    };
    Ok(Show {
        study: study.id,
        manifest: None,
        legacy: true,
        source: "legacy-ledger".into(),
        game: None,
        seal: None,
        ledger_format,
        prereg_path,
        strata,
        cells,
        results,
        spend: Spend {
            total_usd: rules::usd(total),
            cap_usd: None,
            stop_at: None,
            rows_missing_cost: missing,
        },
        state: State {
            status: status.into(),
            sessions_done: done,
            sessions_total: total_sessions,
            last_row_at: last,
        },
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::super::Role;
    use super::super::tests::{ctx, ok};
    use super::*;
    use serde_json::json;

    fn show_json() -> Value {
        ok(
            Role::Owner,
            "study.show",
            json!({"study": "notes-probe-2026-11-28"}),
        )
    }

    #[test]
    fn report_numbers() {
        let d = show_json();
        assert_eq!(
            (
                d["legacy"].clone(),
                d["manifest"].clone(),
                d["ledger_format"].clone()
            ),
            (json!(true), Value::Null, json!("relay"))
        );
        assert_eq!(d["prereg_path"], "docs/notes-probe-2026-11-28.md");
        // (arm, stratum, deaths from per_run values, mean cost to 4 dp as probe-analysis.txt prints it (the report's 3 dp figures round these half up: A-haiku 0.0375 is its $0.038))
        let want = [
            ("A-none", "probe-ckA", 17, 0.0259),
            ("A-matched", "probe-ckA", 5, 0.0368),
            ("A-haiku", "probe-ckA", 17, 0.0375),
            ("B-none", "probe-ckB", 20, 0.0220),
            ("B-matched", "probe-ckB", 6, 0.0385),
            ("B-presence", "probe-ckB", 13, 0.0210),
            ("B-haiku", "probe-ckB", 15, 0.0337),
        ];
        let cells = d["cells"].as_array().unwrap();
        assert_eq!(cells.len(), 7);
        for (arm, st, deaths, mean) in want {
            let c = cells
                .iter()
                .find(|c| c["arm"] == arm)
                .unwrap_or_else(|| panic!("{arm}"));
            assert_eq!(
                (
                    c["stratum"].as_str().unwrap(),
                    c["n_planned"].as_u64().unwrap(),
                    c["n_ok"].as_u64().unwrap()
                ),
                (st, 8, 8),
                "{arm}"
            );
            assert!(c["invalid_by_kind"].as_object().unwrap().is_empty());
            let runs = c["per_run"].as_array().unwrap();
            assert_eq!(runs.len(), 8);
            assert_eq!(
                runs.iter()
                    .map(|r| r["values"]["deaths"].as_u64().unwrap())
                    .sum::<u64>(),
                deaths,
                "{arm} deaths"
            );
            let m = c["cost_usd"].as_f64().unwrap() / 8.0;
            assert!((m - mean).abs() < 0.00005, "{arm} mean cost {m}");
            assert!(c["notes_by_kind"].is_null());
        }
    }

    #[test]
    fn spend_state_strata_results() {
        let d = show_json();
        assert!((d["spend"]["total_usd"].as_f64().unwrap() - 1.7232).abs() < 0.00005);
        assert_eq!(
            (
                d["spend"]["rows_missing_cost"].clone(),
                d["spend"]["cap_usd"].clone(),
                d["spend"]["stop_at"].clone()
            ),
            (json!(0), Value::Null, Value::Null)
        );
        let s = &d["state"];
        assert_eq!(
            (
                s["status"].as_str().unwrap(),
                s["sessions_done"].as_u64().unwrap(),
                s["sessions_total"].as_u64().unwrap()
            ),
            ("done", 56, 56)
        );
        assert!(
            s["last_row_at"]
                .as_str()
                .unwrap()
                .starts_with("2026-11-28T")
        );
        let st = d["strata"].as_array().unwrap();
        assert_eq!(
            st.iter()
                .map(|s| (s["id"].as_str().unwrap(), s["cktick"].as_u64().unwrap()))
                .collect::<Vec<_>>(),
            vec![("probe-ckB", 1885), ("probe-ckA", 0)]
        );
        let names: Vec<&str> = d["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec!["run/probe-analysis.txt", "notes-probe-2026-11-28.md"]
        );
        let f = super::super::tests::fixtures().join("studies/notes-probe-2026-11-28");
        assert_eq!(
            d["results"][0]["text"].as_str().unwrap(),
            std::fs::read_to_string(f.join("run/probe-analysis.txt")).unwrap()
        );
        assert!(
            !d.to_string().contains("/Users/"),
            "no absolute paths in the response"
        );
    }

    #[test]
    fn resolved_runs() {
        let d = show_json();
        let c = d["cells"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["arm"] == "B-presence")
            .unwrap()
            .clone();
        let r = &c["per_run"][0];
        assert_eq!(
            (r["k"].clone(), r["run"].clone(), r["resolved"].clone()),
            (json!(1), json!("mari0/probe-ckB-p01"), json!(true))
        );
        assert_eq!(r["values"]["arm"], "B-presence");
        // probe-ckA is not in the fixtures: the basename comes back, unresolved.
        let a = d["cells"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["arm"] == "A-none")
            .unwrap()
            .clone();
        assert_eq!(a["per_run"][0]["resolved"], json!(false));
        assert!(!a["per_run"][0]["run"].as_str().unwrap().contains('/'));
    }

    #[test]
    fn fixture_costs_are_8_dp_and_no_warnings() {
        let d = show_json();
        assert_eq!(d["warnings"], json!([]));
        let t = d["spend"]["total_usd"].as_f64().unwrap();
        assert_eq!(t, (t * 1e8).round() / 1e8);
    }

    #[test]
    fn legacy_rows_ambiguous_values_and_overfull_cells() {
        let root = std::env::temp_dir().join(format!("pt-api-study-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("syn");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("plan.tsv"),
            "# idx\tcell\tckrun\tcktick\n0\tA\t/x/ck\t5\n",
        )
        .unwrap();
        let ledger = [
            r#"{"arm":"A","k":1,"run":"/x/r1","cost":0.1,"status":"ok"}"#,
            r#"{"arm":"A","k":2,"run":"/x/r2","cost":0.2,"status":"ok"}"#,
            r#"{"arm":"A","k":3,"run":"/x/r3","ingest_rc":0,"replay_rc":0,"cid":"c"}"#,
            r#"{"arm":"A","k":4,"run":"/x/r4","ingest_rc":1,"replay_rc":0,"cid":"c"}"#,
        ];
        std::fs::write(dir.join("ledger.jsonl"), ledger.join("\n")).unwrap();
        // k=1 matches one row; k=2 has two rows with no `run` to tell them apart; k=3 has one row naming another run.
        let rows = r#"[{"arm":"A","k":1,"v":1},{"arm":"A","k":2,"v":2},{"arm":"A","k":2,"v":3},{"arm":"A","k":3,"run":"/x/other","v":4}]"#;
        std::fs::write(dir.join("probe-rows.json"), rows).unwrap();
        let c = Ctx {
            role: Role::Owner,
            roots: Roots::new(&[], &[dir]),
        };
        let d = super::super::call(&c, "study.show", json!({"study": "syn"}));
        let (w, d) = (d.warnings.clone(), d.data.unwrap());
        let cell = &d["cells"][0];
        assert_eq!(
            (cell["n_planned"].clone(), cell["n_ok"].clone()),
            (json!(1), json!(2))
        );
        assert_eq!(
            cell["invalid_by_kind"],
            json!({"unlabelled": 1, "missing_status": 1})
        );
        let vals: Vec<Value> = cell["per_run"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["values"]["v"].clone())
            .collect();
        assert_eq!(vals, vec![json!(1), Value::Null, Value::Null, Value::Null]);
        assert_eq!(d["warnings"].as_array().unwrap().len(), 1);
        assert_eq!(w.len(), 1, "the envelope mirrors data.warnings");
        assert_eq!(
            (cell["cost_usd"].clone(), d["spend"]["total_usd"].clone()),
            (json!(0.3), json!(0.3))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn run_by_basename_prefers_the_game_of_the_path_and_never_guesses() {
        let c = ctx(Role::Owner);
        let p = |s: &str| c.roots.run_by_basename(s).map(|r| r.id());
        assert_eq!(
            p("/x/mari0/runs/probe-ckB-p01").as_deref(),
            Some("mari0/probe-ckB-p01")
        );
        assert_eq!(
            p("/x/other/runs/probe-ckB-p01").as_deref(),
            Some("mari0/probe-ckB-p01"),
            "the only registered game with that dir"
        );
        assert_eq!(p("/x/mari0/runs/nope"), None);
        // Two games with the same run name: the path's game wins, a path of neither is not guessed.
        let fx = super::super::tests::fixtures();
        let root = std::env::temp_dir().join(format!("pt-api-bn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let twin = root.join("twin");
        std::fs::create_dir_all(twin.join("runs")).unwrap();
        std::fs::copy(fx.join("mari0/playtrace.toml"), twin.join("playtrace.toml")).unwrap();
        std::fs::create_dir_all(twin.join("runs/probe-ckB-p01")).unwrap();
        std::fs::copy(
            fx.join("mari0/runs/probe-ckB-p01/trace.jsonl"),
            twin.join("runs/probe-ckB-p01/trace.jsonl"),
        )
        .unwrap();
        let r = Roots::new(&[fx.join("mari0"), twin], &[]);
        assert_eq!(
            r.run_by_basename("/a/twin/runs/probe-ckB-p01")
                .map(|r| r.id())
                .as_deref(),
            Some("twin/probe-ckB-p01")
        );
        assert_eq!(
            r.run_by_basename("/a/mari0/runs/probe-ckB-p01")
                .map(|r| r.id())
                .as_deref(),
            Some("mari0/probe-ckB-p01")
        );
        assert_eq!(
            r.run_by_basename("/a/elsewhere/runs/probe-ckB-p01")
                .map(|r| r.id()),
            None
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unknown_study_and_bad_id() {
        for (id, code) in [("nope", "not_found"), ("../x", "usage")] {
            let e = super::super::call(&ctx(Role::Owner), "study.show", json!({"study": id}));
            assert_eq!(e.error.unwrap().code.name(), code);
        }
    }

    #[test]
    fn prereg_forms() {
        assert_eq!(
            prereg("**Pre-registration:** [docs/a-b.md](../docs/a-b.md) (f84)"),
            Some("docs/a-b.md".into())
        );
        assert_eq!(
            prereg("see playtrace/docs/x.md."),
            Some("playtrace/docs/x.md".into())
        );
        assert_eq!(prereg("no doc here"), None);
        assert_eq!(prereg("docs/x.txt"), None);
    }
}
