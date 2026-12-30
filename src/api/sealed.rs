//! A sealed experiment as a study (hux §2.6): its rows come from the workspace database (`experiment_runs.row_json`,
//! `seal_events`), read-only, and it maps into `studies::Show`. The input is the experiment's workspace dir
//! (`<workspace>/experiments/<game>/<name>`) or a manifest dir holding `experiment.toml` (then the workspace is
//! `PLAYTRACE_WORKSPACE` and the caller names the game dir). Nothing is computed that the Python layer defines: the
//! seal's hash is compared with `records.jsonl` when that export exists, never rebuilt here.
//!
//! # Spec gaps
//! - A cell's `n_planned` is `status.json`'s `planned` when the experiment has exactly one cell; with several
//!   it is 0 and a warning says so (no per-arm plan is in the database or `status.json`).
//! - Rows of every `role` count in their (arm, checkpoint) cell; the writer/reader split is in the row values only.
//! - `manifest` is left `None`: a manifest holds relative paths of the owner's tree.

use super::Ctx;
use super::envelope::{ApiError, UntrustedJson, strip_paths};
use super::ids::{GameRef, Roots};
use super::rules;
use super::studies::{Cell, PerRun, Seal, Show, Spend, State, Stratum};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// The `Show` and what a caller needs to open its runs (a path, so not part of the response).
pub(crate) struct Sealed {
    pub show: Show,
    /// `None` when the game isn't registered (the runs are then unresolved).
    #[allow(dead_code)]
    // ponytail: `view` resolves runs through Roots; a later caller may want the dir
    pub game: Option<GameRef>,
}

/// The row values a viewer may see (no hashes, no transcript or notebook names).
const SAFE: [&str; 8] = [
    "steps",
    "deaths",
    "end_reason",
    "ticks",
    "cost",
    "model",
    "first_death_step",
    "status",
];

fn bad(m: impl Into<String>) -> ApiError {
    ApiError::usage(
        m,
        "pass <workspace>/experiments/<game>/<name>, or a manifest dir with --game <game dir> and PLAYTRACE_WORKSPACE",
    )
}

/// `(workspace, game id, experiment name, parsed manifest)`.
fn locate(
    dir: &Path,
    game_dir: Option<&Path>,
) -> Result<(PathBuf, String, String, Option<toml::Value>), ApiError> {
    let toml_path = dir.join("experiment.toml");
    if toml_path.is_file() {
        let m: toml::Value =
            toml::from_str(&std::fs::read_to_string(&toml_path).map_err(ApiError::internal)?)
                .map_err(|e| bad(format!("experiment.toml: {e}")))?;
        let name = m
            .get("name")
            .and_then(|n| n.as_str())
            .ok_or_else(|| bad("experiment.toml has no name"))?
            .to_string();
        let game = game_dir
            .and_then(Path::file_name)
            .and_then(|g| g.to_str())
            .ok_or_else(|| bad("a manifest dir needs the game dir"))?
            .to_string();
        let ws = crate::store::workspace().map_err(|e| bad(strip_paths(&format!("{e:#}"))))?;
        return Ok((ws, game, name, Some(m)));
    }
    let dir = dir
        .canonicalize()
        .map_err(|_| bad("no such experiment dir"))?;
    let part = |p: Option<&Path>| {
        p.and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .map(String::from)
    };
    let (name, game, exps) = (
        part(Some(&dir)),
        part(dir.parent()),
        part(dir.parent().and_then(Path::parent)),
    );
    match (name, game, exps, dir.ancestors().nth(3)) {
        (Some(n), Some(g), Some(e), Some(ws)) if e == "experiments" => {
            Ok((ws.to_path_buf(), g, n, None))
        }
        _ => Err(bad("not an experiment dir")),
    }
}

fn run_names(runs_dir: &Path) -> HashMap<String, String> {
    std::fs::read_dir(runs_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            Some((
                crate::store::runs::read_run_id(&e.path()).ok()??,
                e.file_name().to_str()?.to_string(),
            ))
        })
        .collect()
}

fn seal(exp_dir: &Path, latest: Option<(String, Option<String>, String)>) -> Option<Seal> {
    let (event, sha, at) = latest?;
    if event != "seal" {
        return Some(Seal {
            sealed: false,
            label: format!("unsealed at {at}"),
            at,
            records_sha256: None,
            verification: "unsealed".into(),
        });
    }
    let (verification, label) = match std::fs::read(exp_dir.join("records.jsonl")) {
        Ok(b) if Some(crate::notebook::sha_hex(&b)) == sha => {
            ("verified", "verified ✓".to_string())
        }
        Ok(_) => (
            "mismatch",
            "mismatch: records.jsonl does not hash to the seal's records_sha256".into(),
        ),
        Err(_) => (
            "not_reverified",
            format!("sealed at {at}, records not re-verified (no records.jsonl export)"),
        ),
    };
    Some(Seal {
        sealed: true,
        at,
        records_sha256: sha,
        verification: verification.into(),
        label,
    })
}

fn q<T: rusqlite::types::FromSql>(
    c: &Connection,
    sql: &str,
    id: &str,
) -> Result<Option<T>, ApiError> {
    c.query_row(sql, [id], |r| r.get(0))
        .optional()
        .map_err(ApiError::internal)
}

pub(crate) fn show(ctx: &Ctx, dir: &Path, game_dir: Option<&Path>) -> Result<Sealed, ApiError> {
    let (ws, game_id, name, manifest) = locate(dir, game_dir)?;
    let id = format!("{game_id}/{name}");
    let exp_dir = ws.join("experiments").join(&game_id).join(&name);
    let c = crate::store::open_ro(&ws).map_err(|e| {
        ApiError::not_found(
            strip_paths(&format!("{e:#}")),
            "set PLAYTRACE_WORKSPACE to the experiment's workspace",
        )
    })?;
    if q::<String>(&c, "SELECT id FROM experiments WHERE id = ?1", &id)?.is_none() {
        return Err(ApiError::not_found(
            format!("no experiment {id} in the workspace"),
            "set PLAYTRACE_WORKSPACE to the experiment's workspace",
        ));
    }
    let mut stmt = c
        .prepare(
            "SELECT row_no, row_json FROM experiment_runs WHERE experiment = ?1 ORDER BY row_no",
        )
        .map_err(ApiError::internal)?;
    let rows: Vec<(i64, Value)> = stmt
        .query_map([&id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .map_err(ApiError::internal)?
        .map(|r| {
            r.map_err(ApiError::internal)
                .and_then(|(n, j)| Ok((n, serde_json::from_str(&j).map_err(ApiError::internal)?)))
        })
        .collect::<Result<_, _>>()?;
    let latest = c
        .query_row("SELECT event, records_sha256, at, last_row_no FROM seal_events WHERE experiment = ?1 ORDER BY n DESC LIMIT 1", [&id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<i64>>(3)?)))
        .optional()
        .map_err(ApiError::internal)?;
    let status: Value = std::fs::read_to_string(exp_dir.join("status.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    let game = match game_dir {
        Some(d) => Roots::new(&[d.to_path_buf()], &[]).game(&game_id).ok(),
        None => ctx.roots.game(&game_id).ok(),
    };
    let (roots, names) = (
        &ctx.roots,
        game.as_ref()
            .map(|g| run_names(&g.runs_dir))
            .unwrap_or_default(),
    );
    let resolve = |rid: Option<&str>, idx: u64| -> (String, bool) {
        let hit = rid
            .zip(game.as_ref())
            .and_then(|(r, g)| roots.run_in(g, names.get(r)?).ok());
        match hit {
            Some(r) => (r.id(), true),
            None => (rid.map_or(format!("row {idx}"), String::from), false),
        }
    };

    let mut warnings = vec![];
    let mut cells: BTreeMap<(String, String), Cell> = BTreeMap::new();
    let (mut total, mut missing, mut last) = (0i64, 0u64, None::<String>);
    let mut cell_units: BTreeMap<(String, String), i64> = BTreeMap::new();
    for (_, r) in &rows {
        let key = (
            r["arm"].as_str().unwrap_or("").to_string(),
            r["checkpoint"].as_str().unwrap_or("").to_string(),
        );
        let cell = cells.entry(key.clone()).or_insert_with(|| Cell {
            arm: key.0.clone(),
            stratum: key.1.clone(),
            n_planned: 0,
            n_ok: 0,
            invalid_by_kind: BTreeMap::new(),
            cost_usd: 0.0,
            per_run: vec![],
            notes_by_kind: None,
        });
        match r["status"].as_str() {
            Some("ok") => cell.n_ok += 1,
            s => {
                *cell
                    .invalid_by_kind
                    .entry(s.unwrap_or("missing_status").into())
                    .or_default() += 1
            }
        }
        if r["cost"].as_f64().is_none() {
            missing += 1;
        }
        let u: i64 = ["cost", "note_cost", "probe_cost"]
            .iter()
            .filter_map(|k| r[*k].as_f64())
            .map(rules::units)
            .sum();
        *cell_units.entry(key).or_default() += u;
        total += u;
        if let Some(w) = r["wall_end"]
            .as_str()
            .filter(|w| last.as_deref().is_none_or(|l| *w > l))
        {
            last = Some(w.into());
        }
        let k = r["idx"].as_u64();
        let (run, resolved) = resolve(r["run_id"].as_str(), k.unwrap_or(0));
        let values: Map<String, Value> = SAFE
            .iter()
            .filter_map(|f| Some((f.to_string(), r.get(*f)?.clone())))
            .collect();
        cell.per_run.push(PerRun {
            run,
            k,
            resolved,
            values: Some(UntrustedJson(Value::Object(values))),
        });
    }
    for (k, u) in cell_units {
        cells.get_mut(&k).expect("a cell with cost exists").cost_usd = rules::usd(u);
    }
    let mut cells: Vec<Cell> = cells.into_values().collect();
    let planned = status["planned"].as_u64();
    match (cells.as_mut_slice(), planned) {
        ([one], Some(p)) => one.n_planned = p,
        (_, Some(p)) => warnings.push(format!(
            "n_planned is 0: status.json plans {p} sessions in all and no per-arm plan is recorded"
        )),
        (_, None) => warnings.push("n_planned is 0: no status.json beside the experiment".into()),
    }
    if planned.is_some() {
        warnings.extend(
            cells
                .iter()
                .filter(|c| c.n_planned > 0 && c.n_ok > c.n_planned)
                .map(|c| {
                    format!(
                        "cell {} in stratum {}: {} ok rows but {} planned sessions",
                        c.arm, c.stratum, c.n_ok, c.n_planned
                    )
                }),
        );
    }
    for c in &mut cells {
        c.per_run.sort_by_key(|r| r.k);
    }

    // strata: the manifest's checkpoints when given, else the checkpoints the rows name.
    let ck = |id: &str, run: Option<&str>, tick: u64| {
        let base = run.map(|r| r.rsplit('/').next().unwrap_or(r).to_string());
        let hit = base
            .as_deref()
            .zip(game.as_ref())
            .and_then(|(b, g)| roots.run_in(g, b).ok());
        Stratum {
            id: id.into(),
            resolved: hit.is_some(),
            ckrun: hit.map(|r| r.id()).or(base).unwrap_or_else(|| id.into()),
            cktick: tick,
        }
    };
    let strata: Vec<Stratum> = match manifest
        .as_ref()
        .and_then(|m| m.get("checkpoint")?.as_array())
    {
        Some(a) => a
            .iter()
            .filter_map(|t| {
                Some(ck(
                    t.get("id")?.as_str()?,
                    t.get("run").and_then(|r| r.as_str()),
                    t.get("tick").and_then(|t| t.as_integer()).unwrap_or(0) as u64,
                ))
            })
            .collect(),
        None => {
            let mut ids: Vec<&str> = cells.iter().map(|c| c.stratum.as_str()).collect();
            ids.dedup();
            ids.into_iter().map(|i| ck(i, None, 0)).collect()
        }
    };

    // spend: our sum, unless the script's own number differs (then its number is shown, with a warning).
    let script = status["spend_usd"].as_f64();
    let total_usd = match script {
        Some(s) if rules::units(s) != total => {
            warnings.push(format!(
                "spend: the rows sum to {} but status.json says {s}; showing status.json's",
                rules::usd(total)
            ));
            s
        }
        _ => rules::usd(total),
    };
    let mfloat = |k: &str| {
        manifest
            .as_ref()
            .and_then(|m| m.get(k))
            .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64)))
    };
    let spend = Spend {
        total_usd,
        cap_usd: mfloat("cap_usd").or(status["cap_usd"].as_f64()),
        stop_at: mfloat("stop_at"),
        rows_missing_cost: missing,
    };

    let latest_seal = latest
        .as_ref()
        .map(|(e, s, at, _)| (e.clone(), s.clone(), at.clone()));
    if let Some((_, _, _, Some(last_row))) = &latest
        && rows.iter().any(|(n, _)| n > last_row)
    {
        warnings.push("rows were added after the seal".into());
    }
    let seal = seal(&exp_dir, latest_seal);
    if seal.is_none() {
        warnings.push("the experiment has no seal event".into());
    }
    let (done, total_sessions) = (rows.len() as u64, planned.unwrap_or(rows.len() as u64));
    let state = status["state"]
        .as_str()
        .map(String::from)
        .unwrap_or_else(|| {
            if done == 0 {
                "planned"
            } else if done >= total_sessions {
                "done"
            } else {
                "stopped"
            }
            .into()
        });
    Ok(Sealed {
        show: Show {
            study: id,
            manifest: None,
            legacy: false,
            source: "sealed-experiment".into(),
            game: Some(game_id),
            seal,
            ledger_format: "none".into(),
            prereg_path: None,
            strata,
            cells,
            results: vec![],
            spend,
            state: State {
                status: state,
                sessions_done: done,
                sessions_total: total_sessions,
                last_row_at: last,
            },
            warnings,
        },
        game,
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Ev, stored_run};
    use super::*;
    use serde_json::json;

    /// A sealed experiment `<tag>/e1` with three rows of one cell (the first is the stored run), in the game's
    /// runs folder, which is also the workspace. Returns the experiment dir.
    fn fixture(tag: &str, status: Value, records: Option<&str>) -> (Ctx, PathBuf) {
        let (ctx, c) = stored_run(tag, &[Ev::Step("hold left", 5, "x")]);
        let game = ctx.roots.game(tag).unwrap();
        let run_id = std::fs::read_to_string(game.runs_dir.join("r1/run.id"))
            .unwrap()
            .trim()
            .to_string();
        let id = format!("{tag}/e1");
        c.execute(
            "INSERT INTO experiments VALUES (?1, 'm', 'p', NULL, 'g', 1)",
            [&id],
        )
        .unwrap();
        let row = |idx: u64, st: &str, rid: Option<&str>| {
            let mut r = json!({"idx": idx, "arm": "none", "role": "reader", "checkpoint": "L2", "status": st, "steps": 40, "deaths": 1, "cost": 0.5, "note_cost": 0.25, "ticks": 9, "model": "m", "wall_end": format!("2026-12-01T06:4{idx}:00Z"), "binary_sha256": "SECRETHASH"});
            if let Some(x) = rid {
                r["run_id"] = json!(x);
            }
            r.to_string()
        };
        for (i, (st, rid)) in [
            ("ok", Some(run_id.as_str())),
            ("ok", Some("ffffffffffffffffffffffffffffffff")),
            ("leak", None),
        ]
        .into_iter()
        .enumerate()
        {
            c.execute(
                "INSERT INTO experiment_runs (experiment, row_json) VALUES (?1, ?2)",
                rusqlite::params![id, row(i as u64 + 1, st, rid)],
            )
            .unwrap();
        }
        let dir = game.runs_dir.join("experiments").join(tag).join("e1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("status.json"), status.to_string()).unwrap();
        let sha = crate::notebook::sha_hex(b"records\n");
        c.execute(
            "INSERT INTO seal_events VALUES (?1, 1, 'seal', ?2, NULL, '2026-12-01T06:47:53Z', 3)",
            rusqlite::params![id, sha],
        )
        .unwrap();
        if let Some(r) = records {
            std::fs::write(dir.join("records.jsonl"), r).unwrap();
        }
        (ctx, dir)
    }

    #[test]
    fn counts_invalid_kinds_values_and_unverified_seal() {
        let (ctx, dir) = fixture(
            "sealed-a",
            json!({"planned": 3, "cap_usd": 1.5, "spend_usd": 2.25, "state": "complete"}),
            None,
        );
        let s = show(&ctx, &dir, None).unwrap();
        let v = serde_json::to_value(&s.show).unwrap();
        assert_eq!(
            (
                v["source"].as_str(),
                v["legacy"].clone(),
                v["game"].as_str()
            ),
            (Some("sealed-experiment"), json!(false), Some("sealed-a"))
        );
        let c = &v["cells"][0];
        assert_eq!(
            (
                c["arm"].as_str(),
                c["stratum"].as_str(),
                c["n_planned"].as_u64(),
                c["n_ok"].as_u64()
            ),
            (Some("none"), Some("L2"), Some(3), Some(2))
        );
        assert_eq!(c["invalid_by_kind"], json!({"leak": 1}));
        assert_eq!(
            c["cost_usd"].as_f64(),
            Some(2.25),
            "cost + note_cost per row"
        );
        assert_eq!(
            (
                c["per_run"][0]["run"].as_str(),
                c["per_run"][0]["resolved"].clone()
            ),
            (Some("sealed-a/r1"), json!(true))
        );
        assert_eq!(c["per_run"][1]["resolved"], json!(false));
        assert_eq!(c["per_run"][0]["values"]["steps"], 40);
        assert!(
            !v.to_string().contains("SECRETHASH")
                && !v.to_string().contains("/var/")
                && !v.to_string().contains("/tmp/")
        );
        assert_eq!(v["seal"]["verification"], "not_reverified");
        assert_eq!(
            v["seal"]["label"],
            "sealed at 2026-12-01T06:47:53Z, records not re-verified (no records.jsonl export)"
        );
        assert_eq!(
            (
                v["spend"]["total_usd"].as_f64(),
                v["spend"]["cap_usd"].as_f64()
            ),
            (Some(2.25), Some(1.5))
        );
        assert_eq!(v["warnings"], json!([]));
        assert_eq!(
            (
                v["state"]["status"].as_str(),
                v["state"]["sessions_done"].as_u64()
            ),
            (Some("complete"), Some(3))
        );
        assert_eq!(s.game.map(|g| g.id), Some("sealed-a".into()));
    }

    #[test]
    fn records_verify_or_mismatch_and_spend_disagreement_warns() {
        let (ctx, dir) = fixture(
            "sealed-b",
            json!({"planned": 3, "spend_usd": 9.0}),
            Some("records\n"),
        );
        let v = serde_json::to_value(show(&ctx, &dir, None).unwrap().show).unwrap();
        assert_eq!(
            (
                v["seal"]["verification"].as_str(),
                v["seal"]["label"].as_str()
            ),
            (Some("verified"), Some("verified ✓"))
        );
        assert_eq!(
            v["spend"]["total_usd"].as_f64(),
            Some(9.0),
            "the script's number is shown"
        );
        assert!(
            v["warnings"][0]
                .as_str()
                .unwrap()
                .contains("rows sum to 2.25"),
            "{}",
            v["warnings"]
        );
        std::fs::write(dir.join("records.jsonl"), "edited\n").unwrap();
        let v = serde_json::to_value(show(&ctx, &dir, None).unwrap().show).unwrap();
        assert_eq!(v["seal"]["verification"], "mismatch");
    }
}
