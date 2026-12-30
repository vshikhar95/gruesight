//! `runs.list` and `run.show` (backend.md §3.1, §3.2; hux §2.2, §2.3a). Headers, line counts and small sidecar
//! files only: no replay, no row cache. One row builder (`derive`) feeds both resources.

use super::Ctx;
use super::envelope::{ApiError, Untrusted, limit, page, strip_paths};
use super::ids::{self, RunRef, lines};
use super::rules::{self, CostSrc, Human, Replay};
use crate::protocol::{
    CoreStamp, Header, MemorySettings, Mode, ParentRef, Screen, SettingOverride, Who,
};
use crate::settings::{CONFIG_COPY, RunSettings, parse_config};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

// ---------------------------------------------------------------- shared derivation

/// The numbers both resources show (a `runs.list` row and `run.show`'s `stats`).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Stats {
    /// Distinct models on record (agent.jsonl, claude.json, autoplay config); sorted.
    pub models: Vec<String>,
    /// Lines of `wall.jsonl`.
    pub steps: usize,
    /// Sum of `inputs.jsonl` frames (absolute: a fork's inputs carry its parent's prefix).
    pub end_tick: u64,
    /// Fail-standard events among the run's own events (a fork's inherited ones are not counted). `None` when the
    /// game declares no fail kind: unknown, not 0.
    pub deaths: Option<u64>,
    /// Only for games that map a `setback` kind.
    pub setbacks: Option<u64>,
    /// `None` when unknown, never 0.
    pub cost: Option<f64>,
    pub cost_src: CostSrc,
    /// `model_request` lines of `agent.jsonl` with no `cost_usd`: the cost is a lower bound when this is not 0.
    pub requests_without_cost: u64,
    /// `None` when the run was never checked.
    pub checks_failed: Option<usize>,
    pub live: bool,
    pub feedback_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Player {
    Human,
    Agent,
}

struct Built {
    header: Header,
    stats: Stats,
    replay: Replay,
    human: Option<Human>,
}

fn derive(run: &RunRef) -> Result<Built, ApiError> {
    let t = rules::trace(run)?;
    let agent = rules::agent(run)?;
    let (deaths, setbacks) = rules::deaths(&t.header, &t.events);
    let (cost, cost_src) = rules::cost(run, &agent)?;
    let end_tick = rules::end_tick(run)?;
    let stats = Stats {
        models: rules::models(run, &agent)?,
        steps: run.read(crate::run::WALL)?.map_or(0, |w| lines(&w).count()),
        end_tick,
        deaths,
        setbacks,
        cost,
        cost_src,
        requests_without_cost: agent
            .iter()
            .filter(|a| a.kind == crate::protocol::AgentKind::ModelRequest && a.cost_usd.is_none())
            .count() as u64,
        checks_failed: rules::checks_failed(run)?,
        live: rules::live(run),
        feedback_count: rules::feedback(run)?.len(),
    };
    Ok(Built {
        header: t.header,
        stats,
        replay: rules::replay(run, end_tick)?,
        human: rules::human(run)?,
    })
}

/// `memory` with its notebook path made safe: relative stays, absolute becomes `…/basename`.
fn memory(h: &Header) -> Option<MemorySettings> {
    h.memory.clone().map(|mut m| {
        m.notebook = m.notebook.map(|n| strip_paths(&n));
        m
    })
}

// ---------------------------------------------------------------- runs.list

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Filter {
    /// A model in the run's `models`.
    pub model: Option<String>,
    pub preset: Option<String>,
    /// The parent run: `game/run` or the bare run name.
    pub parent: Option<String>,
    /// Runs created at or after this ISO-8601 UTC time or date prefix (`2026-11-28`, `2026-11-28T10:00:00Z`), compared as text.
    pub since: Option<String>,
    /// Only live runs (true) or only runs that are not live (false).
    pub live: Option<bool>,
}

/// `id` is newest first by `created` (run ids are not all timestamps, e.g. `probe-ckB-p01`); the others are
/// descending, a missing cost last. Ties are broken by id order.
#[derive(Debug, Default, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    #[default]
    Id,
    Cost,
    Deaths,
    EndTick,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListReq {
    pub game: String,
    pub filter: Option<Filter>,
    pub sort: Option<Sort>,
    pub cursor: Option<String>,
    /// Default 100, maximum 1000.
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Row {
    /// `game/run`.
    pub run: String,
    pub created: String,
    pub seed: u32,
    pub start: String,
    pub mode: Mode,
    pub strict: bool,
    /// As the header records it; `None` on runs recorded before fact channels.
    pub facts: Option<Vec<String>>,
    pub preset: Option<String>,
    /// The notebook is relative to the runs dir, or `…/name`.
    pub memory: Option<MemorySettings>,
    pub who: Option<Who>,
    pub parent: Option<ParentRef>,
    #[serde(flatten)]
    pub stats: Stats,
    pub replay: Replay,
    pub player: Player,
    /// A human run's free label.
    pub player_tag: Option<Untrusted>,
}

fn row(run: &RunRef, b: Built) -> Row {
    let h = &b.header;
    Row {
        run: run.id(),
        created: h.created.clone(),
        seed: h.seed,
        start: h.start.clone(),
        mode: h.mode,
        strict: h.strict,
        facts: h.facts.clone(),
        preset: h.preset.clone(),
        memory: memory(h),
        who: h.who.clone(),
        parent: h.parent.clone(),
        player: if b.human.is_some() {
            Player::Human
        } else {
            Player::Agent
        },
        player_tag: b.human.and_then(|h| h.player_tag),
        stats: b.stats,
        replay: b.replay,
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct List {
    pub game: String,
    pub runs: Vec<Row>,
    pub next_cursor: Option<String>,
    /// Run dirs left out: a name that is not a valid id, or a trace that did not read.
    pub skipped: usize,
}

/// Every run dir of the game that holds a `trace.jsonl`, as rows, and how many were skipped.
fn rows(ctx: &Ctx, game: &ids::GameRef) -> Result<(Vec<Row>, usize), ApiError> {
    let (mut out, mut skipped) = (vec![], 0);
    for e in std::fs::read_dir(&game.runs_dir)
        .map_err(ApiError::internal)?
        .flatten()
    {
        if !e.path().join(crate::run::TRACE).is_file() {
            continue; // notebook files, scratch dirs
        }
        let r = e
            .file_name()
            .to_str()
            .ok_or(())
            .and_then(|n| ctx.roots.run_in(game, n).map_err(drop))
            .and_then(|r| derive(&r).map(|b| row(&r, b)).map_err(drop));
        match r {
            Ok(r) => out.push(r),
            Err(()) => skipped += 1,
        }
    }
    Ok((out, skipped))
}

fn id_order(a: &Row, b: &Row) -> std::cmp::Ordering {
    b.created.cmp(&a.created).then_with(|| b.run.cmp(&a.run))
}

pub fn list(ctx: &Ctx, req: ListReq) -> Result<List, ApiError> {
    let game = ctx.roots.game(&req.game)?;
    let n = limit(req.limit, 100, 1000)?;
    let f = req.filter.unwrap_or_default();
    if let Some(s) = &f.since {
        // ponytail: text comparison of UTC ISO times; a non-UTC offset would compare wrongly, so refuse it.
        let ok = s.len() >= 4
            && s.starts_with(|c: char| c.is_ascii_digit())
            && s.chars().all(|c| c.is_ascii_digit() || "-:.TZ".contains(c));
        if !ok {
            return Err(ApiError::usage(
                format!("since {s:?} is not an ISO-8601 UTC time"),
                "pass e.g. 2026-11-28 or 2026-11-28T10:00:00Z",
            ));
        }
    }
    let parent = f
        .parent
        .as_deref()
        .map(|p| p.strip_prefix(&format!("{}/", game.id)).unwrap_or(p));
    let (mut rows, skipped) = rows(ctx, &game)?;
    rows.retain(|r| {
        f.model.as_ref().is_none_or(|m| r.stats.models.contains(m))
            && f.preset
                .as_ref()
                .is_none_or(|p| r.preset.as_ref() == Some(p))
            && parent.is_none_or(|p| r.parent.as_ref().is_some_and(|x| x.run == p))
            && f.since
                .as_ref()
                .is_none_or(|s| r.created.as_str() >= s.as_str())
            && f.live.is_none_or(|l| r.stats.live == l)
    });
    rows.sort_by(|a, b| {
        match req.sort.unwrap_or_default() {
            Sort::Id => id_order(a, b),
            Sort::Cost => match (a.stats.cost, b.stats.cost) {
                (Some(x), Some(y)) => y.total_cmp(&x),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            },
            Sort::Deaths => b.stats.deaths.cmp(&a.stats.deaths), // a missing count sorts last
            Sort::EndTick => b.stats.end_tick.cmp(&a.stats.end_tick),
        }
        .then_with(|| id_order(a, b))
    });
    let (runs, next_cursor) = page(rows, req.cursor.as_deref(), n, |r| json!(r.run))?;
    Ok(List {
        game: game.id,
        runs,
        next_cursor,
        skipped,
    })
}

// ---------------------------------------------------------------- run.show

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShowReq {
    /// `game/run`.
    pub run: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct BuildView {
    pub commit: String,
    pub prefix: String,
    /// `snapshot` when the run carries its own copy of a dirty tree. The adapter argv is not returned.
    pub snapshot: Option<String>,
}

/// An allowlist of the header: no adapter or renderer argv, no `agent.transcript` path.
#[derive(Debug, Serialize, JsonSchema)]
pub struct HeaderView {
    pub protocol: String,
    pub game: String,
    pub game_version: String,
    pub git: Option<String>,
    pub seed: u32,
    pub start: String,
    pub tick_rate: u32,
    pub screen: Screen,
    pub mode: Mode,
    pub strict: bool,
    pub created: String,
    pub hash_interval: u64,
    pub build: Option<BuildView>,
    pub core: Option<CoreStamp>,
    pub parent: Option<ParentRef>,
    pub facts: Option<Vec<String>>,
    pub profile: Option<String>,
    pub preset: Option<String>,
    pub memory: Option<MemorySettings>,
    pub who: Option<Who>,
    /// Only the known keys `levelset` and `character`.
    pub settings: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
pub enum Source {
    #[serde(rename = "file")]
    File,
    #[serde(rename = "preset")]
    Preset,
    #[serde(rename = "default")]
    Default,
    #[serde(rename = "flag")]
    Flag,
    #[serde(rename = "legacy-argv")]
    LegacyArgv,
    /// Spec gap: not in backend.md §3.2. A legacy run's header fields (mode, strict, facts).
    #[serde(rename = "header")]
    Header,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ConfigField {
    pub field: String,
    /// A single value, or the list of distinct values a legacy run's calls used.
    pub value: Value,
    pub source: Source,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct CopyCommands {
    /// Relative to the game dir; `T`, `A`, `B` and `N` are placeholders.
    pub fork: String,
    pub bundle: String,
    pub replay: String,
    pub end_tick: u64,
    /// The parent's tick, for a fork.
    pub fork_tick: Option<u64>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Show {
    pub run: String,
    pub header: HeaderView,
    pub effective_config: Vec<ConfigField>,
    /// The run records none of the run-settings fields (v1): the flags come from the calls' argv.
    pub legacy: bool,
    /// The header's config hash.
    pub config_sha256: Option<String>,
    /// Spec gap: no manifest is written yet.
    pub manifest_sha256: Option<String>,
    /// Spec gap: the header has no lexicon field yet (core step 8).
    pub lexicon_sha256: Option<String>,
    pub build: Option<BuildView>,
    pub core: Option<CoreStamp>,
    pub overrides: Vec<SettingOverride>,
    pub replay: Replay,
    pub human: Option<Human>,
    /// Runs in the same runs dir forked from this one.
    pub children: Vec<String>,
    pub copy_commands: CopyCommands,
    pub stats: Stats,
}

fn build_view(h: &Header) -> Option<BuildView> {
    h.build.as_ref().map(|b| BuildView {
        commit: b.commit.clone(),
        prefix: b.prefix.clone(),
        snapshot: b.snapshot.clone(),
    })
}

fn header_view(h: &Header) -> HeaderView {
    let settings = ["levelset", "character"]
        .iter()
        .filter_map(|k| {
            h.settings.get(*k).map(|v| {
                (
                    k.to_string(),
                    if let Value::String(s) = v {
                        Value::String(strip_paths(s))
                    } else {
                        v.clone()
                    },
                )
            })
        })
        .collect();
    HeaderView {
        protocol: h.protocol.clone(),
        game: h.game.clone(),
        game_version: h.game_version.clone(),
        git: h.git.clone(),
        seed: h.seed,
        start: h.start.clone(),
        tick_rate: h.tick_rate,
        screen: h.screen,
        mode: h.mode,
        strict: h.strict,
        created: h.created.clone(),
        hash_interval: h.hash_interval,
        build: build_view(h),
        core: h.core.clone(),
        parent: h.parent.clone(),
        facts: h.facts.clone(),
        profile: h.profile.clone(),
        preset: h.preset.clone(),
        memory: memory(h),
        who: h.who.clone(),
        settings,
    }
}

/// A run with the run-settings fields: each setting's value from `RunSettings`, its source from the overrides,
/// the run's `config.toml` and the preset. Spec gap: a flag that matched the config file, or that was given
/// where the file is silent, is not recorded as an override and reads as `file` or `preset`/`default`; a fork's
/// settings inherited from its parent also read as `default`.
fn settings_fields(run: &RunRef, h: &Header) -> Result<Vec<ConfigField>, ApiError> {
    let s = RunSettings::of(h);
    let cfg = run
        .read(CONFIG_COPY)?
        .and_then(|t| parse_config(t.as_bytes(), CONFIG_COPY).ok());
    let mem = cfg.as_ref().and_then(|c| c.memory.as_ref());
    let who = cfg.as_ref().and_then(|c| c.who.as_ref());
    // (field, value, set in config.toml, set by every preset)
    let mut v: Vec<(&str, Value, bool, bool)> = vec![
        (
            "mode",
            json!(s.mode),
            cfg.as_ref().is_some_and(|c| c.mode.is_some()),
            true,
        ),
        (
            "strict",
            json!(s.strict),
            cfg.as_ref().is_some_and(|c| c.strict.is_some()),
            true,
        ),
        (
            "facts",
            json!(s.facts.names()),
            cfg.as_ref().is_some_and(|c| c.facts.is_some()),
            true,
        ),
        (
            "window",
            json!(s.window),
            cfg.as_ref().is_some_and(|c| c.window.is_some()),
            false,
        ),
        (
            "memory.read",
            json!(if s.read { "on" } else { "off" }),
            mem.is_some_and(|m| m.read.is_some()),
            true,
        ),
        (
            "memory.write",
            json!(s.write),
            mem.is_some_and(|m| m.write.is_some()),
            true,
        ),
        (
            "memory.shown",
            json!(s.shown),
            mem.is_some_and(|m| m.shown.is_some()),
            false,
        ),
    ];
    if let Some(n) = &s.notebook {
        v.push((
            "memory.notebook",
            json!(strip_paths(n)),
            mem.is_some_and(|m| m.notebook.is_some()),
            false,
        ));
    }
    if let Some(f) = &s.filter {
        v.push((
            "memory.filter",
            json!(f),
            mem.is_some_and(|m| m.filter.is_some()),
            false,
        ));
    }
    if let Some(w) = &s.who {
        if let Some(m) = &w.player_model {
            v.push((
                "who.player_model",
                json!(m),
                who.is_some_and(|w| w.player_model.is_some()),
                false,
            ));
        }
        if let Some(m) = &w.writer_model {
            v.push((
                "who.writer_model",
                json!(m),
                who.is_some_and(|w| w.writer_model.is_some()),
                false,
            ));
        }
    }
    Ok(v.into_iter()
        .map(|(field, value, in_file, by_preset)| {
            let source = if h.overrides.iter().any(|o| o.field == field) {
                Source::Flag
            } else if in_file {
                Source::File
            } else if by_preset && h.preset.is_some() {
                Source::Preset
            } else {
                Source::Default
            };
            ConfigField {
                field: field.into(),
                value,
                source,
            }
        })
        .collect())
}

/// A v1 run: mode, strict and facts from the header (`header`), then the per-call flags found in the distinct
/// `wall.jsonl` commands (`legacy-argv`), each with the distinct values seen.
/// ponytail: the argv is split on whitespace (the recorded command is a joined argv; a quoted argument with a
/// space would split). Upgrade to a shell-words parser if such paths appear.
fn legacy_fields(run: &RunRef, h: &Header) -> Result<Vec<ConfigField>, ApiError> {
    let s = RunSettings::of(h);
    let mut out = vec![
        ConfigField {
            field: "mode".into(),
            value: json!(s.mode),
            source: Source::Header,
        },
        ConfigField {
            field: "strict".into(),
            value: json!(s.strict),
            source: Source::Header,
        },
        ConfigField {
            field: "facts".into(),
            value: json!(s.facts.names()),
            source: Source::Header,
        },
    ];
    let commands: BTreeSet<String> = rules::wall(run)?
        .into_iter()
        .filter_map(|w| w.command)
        .collect();
    let mut seen: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for c in &commands {
        let w: Vec<&str> = c.split_whitespace().collect();
        for (i, tok) in w.iter().enumerate() {
            let (flag, inline) = tok
                .split_once('=')
                .map_or((*tok, None), |(f, v)| (f, Some(v)));
            let next = || w.get(i + 1).filter(|n| !n.starts_with("--")).copied();
            let (name, val) = match flag {
                "--notes" => ("notes", Some(inline.unwrap_or("both"))), // bare --notes = both; the value needs `=`
                "--mode" => ("mode", inline.or_else(next)),
                "--facts" => ("facts", inline.or_else(next)),
                "--notebook" => ("notebook", inline.or_else(next)),
                "--strict" => ("strict", Some("true")),
                "--experience-since-fork" => ("experience-since-fork", Some("true")),
                _ => continue,
            };
            if let Some(v) = val {
                seen.entry(name).or_default().insert(strip_paths(v));
            }
        }
    }
    for (field, vals) in seen {
        let one = |v: &String| {
            if v == "true" && matches!(field, "strict" | "experience-since-fork") {
                json!(true)
            } else {
                json!(v)
            }
        };
        let value = if vals.len() == 1 {
            one(vals.iter().next().unwrap())
        } else {
            Value::Array(vals.iter().map(one).collect())
        };
        out.push(ConfigField {
            field: field.into(),
            value,
            source: Source::LegacyArgv,
        });
    }
    Ok(out)
}

pub fn show(ctx: &Ctx, req: ShowReq) -> Result<Show, ApiError> {
    let run = ctx.roots.run(&req.run)?;
    let b = derive(&run)?;
    let h = &b.header;
    let legacy = !RunSettings::of(h).fresh;
    let effective_config = if legacy {
        legacy_fields(&run, h)?
    } else {
        settings_fields(&run, h)?
    };
    // Children: header-only reads of the sibling runs.
    let mut children: Vec<String> = std::fs::read_dir(&run.game.runs_dir)
        .map_err(ApiError::internal)?
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_str()?.to_string();
            ids::component(&n, "run").ok()?;
            let p = crate::settings::header_of(&e.path())?.parent?;
            (p.run == run.name).then(|| format!("{}/{n}", run.game.id))
        })
        .collect();
    children.sort();
    let at = format!(
        "{}/{}",
        ids::rel(&run.game.dir, &run.game.runs_dir),
        run.name
    );
    Ok(Show {
        run: run.id(),
        header: header_view(h),
        effective_config,
        legacy,
        config_sha256: h.config.as_ref().map(|c| c.sha256.clone()),
        manifest_sha256: None,
        lexicon_sha256: None,
        build: build_view(h),
        core: h.core.clone(),
        overrides: h
            .overrides
            .iter()
            .map(|o| crate::protocol::SettingOverride {
                field: o.field.clone(),
                config: strip_paths(&o.config),
                flag: strip_paths(&o.flag),
            })
            .collect(),
        replay: b.replay.clone(),
        human: b.human.clone(),
        children,
        copy_commands: CopyCommands {
            fork: format!("playtrace fork {at} --at T"),
            bundle: format!("playtrace bundle {at} A-B --frames-every N"),
            replay: format!("playtrace replay {at}"),
            end_tick: b.stats.end_tick,
            fork_tick: rules::fork_tick(h),
        },
        stats: b.stats,
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{ctx, ok};
    use super::super::{Code, Ctx, Role, Roots, call};
    use super::*;
    use serde_json::json;

    fn ids(d: &Value) -> Vec<&str> {
        d["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["run"].as_str().unwrap())
            .collect()
    }
    fn row(game: &str, name: &str) -> Value {
        let d = ok(Role::Owner, "runs.list", json!({"game": game}));
        d["runs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["run"] == format!("{game}/{name}"))
            .unwrap()
            .clone()
    }
    fn no_paths(v: &Value) {
        let s = v.to_string();
        for bad in ["/Users/", "/private/", "/home/", "/tmp/"] {
            assert!(!s.contains(bad), "{bad} in {s}");
        }
    }

    #[test]
    fn list_counts_and_order() {
        let m = ok(Role::Owner, "runs.list", json!({"game": "mari0"}));
        // The file notebook.smoke.jsonl is not a run and not counted as skipped.
        assert_eq!(
            ids(&m),
            [
                "mari0/20261127T215720Z-s7-R-none-k02-nr",
                "mari0/20261127T215720Z-s7-R-none-k01",
                "mari0/probe-ckB-p01",
                "mari0/probe-ckB"
            ]
        );
        assert_eq!(m["skipped"], 0);
        assert_eq!(m["next_cursor"], Value::Null);
        let s = ok(Role::Operator, "runs.list", json!({"game": "sdlpop"}));
        assert_eq!(ids(&s).len(), 5);
        assert_eq!(ids(&s)[0], "sdlpop/20261128T104424Z-s3039323710");
        no_paths(&m);
        no_paths(&s);
    }

    #[test]
    fn fork_deaths_exclude_inherited_events() {
        // k02-nr forks k01 at 2037; its trace carries a fail at tick 387 that must not count.
        let r = row("mari0", "20261127T215720Z-s7-R-none-k02-nr");
        assert_eq!(
            r["parent"],
            json!({"run": "20261127T215720Z-s7-R-none-k01", "tick": 2037})
        );
        assert_eq!(
            (
                r["deaths"].clone(),
                r["end_tick"].clone(),
                r["steps"].clone()
            ),
            (json!(1), json!(2911), json!(34))
        );
        assert_eq!(r["setbacks"], Value::Null);
        let k1 = row("mari0", "20261127T215720Z-s7-R-none-k01");
        assert_eq!(
            (k1["deaths"].clone(), k1["end_tick"].clone()),
            (json!(2), json!(2037))
        );
    }

    #[test]
    fn agent_run_row() {
        let r = row("mari0", "probe-ckB-p01");
        assert_eq!(
            (
                r["end_tick"].clone(),
                r["deaths"].clone(),
                r["steps"].clone()
            ),
            (json!(4197), json!(3), json!(47))
        );
        assert!((r["cost"].as_f64().unwrap() - 0.02750828).abs() < 1e-9);
        assert_eq!(r["cost_src"], "otel");
        assert_eq!(r["models"], json!(["claude-haiku-5-5"]));
        assert_eq!(r["replay"]["status"], "ok");
        assert_eq!(r["replay"]["hashes_verified"], 152);
        assert_eq!(
            r["replay"]["badge"],
            "replay-deterministic ✓ (152 hashes match)"
        );
        assert_eq!(
            (
                r["player"].clone(),
                r["player_tag"].clone(),
                r["feedback_count"].clone()
            ),
            (json!("agent"), Value::Null, json!(0))
        );
        assert_eq!(r["facts"], json!(["experience"]));
        assert_eq!(r["parent"], json!({"run": "probe-ckB", "tick": 1885}));
        // A run with nothing recorded: unknown cost is null, never 0; never checked.
        let p = row("mari0", "probe-ckB");
        assert_eq!(
            (
                p["cost"].clone(),
                p["cost_src"].clone(),
                p["replay"]["status"].clone(),
                p["steps"].clone()
            ),
            (
                Value::Null,
                json!("missing"),
                json!("not_checked"),
                json!(0)
            )
        );
        assert_eq!(p["checks_failed"], Value::Null);
    }

    #[test]
    fn replay_badges_and_unknown_deaths() {
        let log = |l: &str| super::super::tests::scratch_run("replay", &[("cycle/replay.log", l)]);
        let badge = |l: &str| {
            let r = call(&log(l), "run.show", json!({"run": "replay/r1"}))
                .data
                .unwrap();
            (r["replay"]["status"].clone(), r["replay"]["badge"].clone())
        };
        assert_eq!(
            badge("ok: replayed 4197 ticks, verified 152 hashes\n"),
            (
                json!("ok"),
                json!("replay-deterministic ✓ (152 hashes match)")
            )
        );
        assert_eq!(
            badge("ok: replayed 4197 ticks, verified 0 hashes\n"),
            (
                json!("ok"),
                json!("replay-deterministic ✓ (0 hashes checked)")
            )
        );
        assert_eq!(
            badge("ok: replayed 3000 ticks, verified 90 hashes\n"),
            (
                json!("stale"),
                json!("replay log is stale (replayed 3000 of 4197 ticks)")
            )
        );
        // No fail kind in the header: deaths are unknown, not 0.
        let t = rules::trace(&log("").roots.run("replay/r1").unwrap()).unwrap();
        let mut h = t.header.clone();
        assert_eq!(rules::deaths(&h, &t.events).0, Some(3));
        h.event_kinds.clear();
        assert_eq!(rules::deaths(&h, &t.events), (None, None));
        let r = row("mari0", "probe-ckB-p01");
        assert_eq!(r["requests_without_cost"], 0);
    }

    #[test]
    fn human_runs() {
        let a = row("sdlpop", "20261128T103725Z-s2169277936");
        let b = row("sdlpop", "20261128T104424Z-s3039323710");
        assert_eq!(
            (
                a["player"].clone(),
                a["player_tag"].clone(),
                a["feedback_count"].clone(),
                a["end_tick"].clone(),
                a["steps"].clone()
            ),
            (
                json!("human"),
                json!("first try"),
                json!(1),
                json!(81),
                json!(10)
            )
        );
        assert_eq!(
            (
                b["player"].clone(),
                b["player_tag"].clone(),
                b["feedback_count"].clone(),
                b["end_tick"].clone(),
                b["steps"].clone(),
                b["deaths"].clone()
            ),
            (
                json!("human"),
                json!("second try"),
                json!(4),
                json!(3333),
                json!(569),
                json!(7)
            )
        );
    }

    #[test]
    fn cost_source_otel_wins_over_claude_json() {
        // 20261124T213548Z-s0 has both agent.jsonl and a trimmed cycle/claude.json (total 0.1624781).
        let r = row("sdlpop", "20261124T213548Z-s0");
        assert_eq!(r["cost_src"], "otel");
        assert_eq!(r["cost"], json!(0.1624781));
        assert_eq!(
            (
                r["end_tick"].clone(),
                r["steps"].clone(),
                r["deaths"].clone()
            ),
            (json!(397), json!(23), json!(0))
        );
        assert_eq!(r["replay"]["hashes_verified"], 30);
        let none = row("sdlpop", "20261125T045824Z-s0");
        assert_eq!(
            (none["cost"].clone(), none["cost_src"].clone()),
            (Value::Null, json!("missing"))
        );
    }

    #[test]
    fn pagination_walks_every_row_under_every_sort() {
        for sort in ["id", "cost", "deaths", "end_tick"] {
            let all = ok(
                Role::Owner,
                "runs.list",
                json!({"game": "mari0", "sort": sort}),
            );
            let all = ids(&all).iter().map(|s| s.to_string()).collect::<Vec<_>>();
            let (mut seen, mut cursor, mut pages) = (vec![], None::<String>, 0);
            loop {
                let d = ok(
                    Role::Owner,
                    "runs.list",
                    json!({"game": "mari0", "sort": sort, "limit": 2, "cursor": cursor}),
                );
                assert!(ids(&d).len() <= 2);
                seen.extend(ids(&d).iter().map(|s| s.to_string()));
                pages += 1;
                cursor = d["next_cursor"].as_str().map(String::from);
                if cursor.is_none() {
                    break;
                }
            }
            assert_eq!((pages, seen), (2, all), "{sort}");
        }
        let e = call(
            &ctx(Role::Owner),
            "runs.list",
            json!({"game": "mari0", "cursor": "zz"}),
        );
        assert_eq!(e.error.unwrap().code, Code::Usage);
        let e = call(
            &ctx(Role::Owner),
            "runs.list",
            json!({"game": "mari0", "limit": 1001}),
        );
        assert_eq!(e.error.unwrap().code, Code::Usage);
    }

    #[test]
    fn sorts_and_filters() {
        let by = |sort: &str| {
            let d = ok(
                Role::Owner,
                "runs.list",
                json!({"game": "mari0", "sort": sort}),
            );
            ids(&d).iter().map(|s| s.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(
            by("deaths"),
            [
                "mari0/probe-ckB-p01",
                "mari0/20261127T215720Z-s7-R-none-k01",
                "mari0/20261127T215720Z-s7-R-none-k02-nr",
                "mari0/probe-ckB"
            ]
        );
        assert_eq!(
            by("end_tick"),
            [
                "mari0/probe-ckB-p01",
                "mari0/20261127T215720Z-s7-R-none-k02-nr",
                "mari0/20261127T215720Z-s7-R-none-k01",
                "mari0/probe-ckB"
            ]
        );
        // cost: 0.0275 (p01) > 0.0203 (k02-nr) > 0.0198 (k01); the unknown cost is last.
        assert_eq!(
            by("cost"),
            [
                "mari0/probe-ckB-p01",
                "mari0/20261127T215720Z-s7-R-none-k02-nr",
                "mari0/20261127T215720Z-s7-R-none-k01",
                "mari0/probe-ckB"
            ]
        );
        let f = |filter: Value| {
            let d = ok(
                Role::Owner,
                "runs.list",
                json!({"game": "mari0", "filter": filter}),
            );
            ids(&d).iter().map(|s| s.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(
            f(json!({"parent": "mari0/20261127T215720Z-s7-R-none-k01"})),
            ["mari0/20261127T215720Z-s7-R-none-k02-nr"]
        );
        assert_eq!(f(json!({"parent": "probe-ckB"})), ["mari0/probe-ckB-p01"]);
        assert_eq!(f(json!({"model": "claude-haiku-5-5"})).len(), 3);
        assert_eq!(f(json!({"model": "nope"})).len(), 0);
        assert_eq!(f(json!({"preset": "learn"})).len(), 0);
        assert_eq!(
            f(json!({"since": "2026-11-27T20:00:00Z"})),
            [
                "mari0/20261127T215720Z-s7-R-none-k02-nr",
                "mari0/20261127T215720Z-s7-R-none-k01"
            ]
        );
        // `live` follows file mtimes (a fresh checkout reads as live), so check it against the rows themselves.
        let live = f(json!({"live": true})).len() + f(json!({"live": false})).len();
        assert_eq!(live, 4);
        let e = call(
            &ctx(Role::Owner),
            "runs.list",
            json!({"game": "mari0", "filter": {"since": "yesterday"}}),
        );
        assert_eq!(e.error.unwrap().code, Code::Usage);
    }

    #[test]
    fn show_legacy_agent_run() {
        let d = ok(
            Role::Owner,
            "run.show",
            json!({"run": "mari0/probe-ckB-p01"}),
        );
        no_paths(&d);
        assert_eq!(d["legacy"], true);
        let cfg: Vec<(String, Value, String)> = d["effective_config"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["field"].as_str().unwrap().into(),
                    c["value"].clone(),
                    c["source"].as_str().unwrap().into(),
                )
            })
            .collect();
        let want = |f: &str, v: Value, s: &str| {
            assert!(cfg.contains(&(f.into(), v, s.into())), "{f} {s} in {cfg:?}")
        };
        want("mode", json!("blind"), "header");
        want("strict", json!(false), "header");
        want("facts", json!(["experience"]), "header");
        want("experience-since-fork", json!(true), "legacy-argv");
        want("notes", json!("both"), "legacy-argv");
        want("notebook", json!("…/B-presence-p01.jsonl"), "legacy-argv");
        assert_eq!(cfg.len(), 6);
        assert_eq!(
            d["header"]["build"],
            json!({"commit": "b74c15884f8364cd410083e9accc415ad1cfb47c", "prefix": "", "snapshot": null})
        );
        assert!(!d["header"].to_string().contains("luajit"));
        assert_eq!(
            d["header"]["parent"],
            json!({"run": "probe-ckB", "tick": 1885})
        );
        assert_eq!(d["header"]["settings"], json!({}));
        assert_eq!(
            (
                d["config_sha256"].clone(),
                d["manifest_sha256"].clone(),
                d["lexicon_sha256"].clone()
            ),
            (Value::Null, Value::Null, Value::Null)
        );
        assert_eq!(d["replay"]["hashes_verified"], 152);
        assert_eq!(d["human"], Value::Null);
        assert_eq!(d["children"], json!([]));
        assert_eq!(
            d["copy_commands"],
            json!({"fork": "playtrace fork runs/probe-ckB-p01 --at T", "bundle": "playtrace bundle runs/probe-ckB-p01 A-B --frames-every N", "replay": "playtrace replay runs/probe-ckB-p01", "end_tick": 4197, "fork_tick": 1885})
        );
        let s = &d["stats"];
        assert!((s["cost"].as_f64().unwrap() - 0.02750828).abs() < 1e-9);
        assert_eq!(
            (
                s["deaths"].clone(),
                s["steps"].clone(),
                s["end_tick"].clone(),
                s["cost_src"].clone(),
                s["feedback_count"].clone()
            ),
            (json!(3), json!(47), json!(4197), json!("otel"), json!(0))
        );
    }

    #[test]
    fn show_children_and_legacy_argv_values() {
        let d = ok(
            Role::Operator,
            "run.show",
            json!({"run": "mari0/20261127T215720Z-s7-R-none-k01"}),
        );
        assert_eq!(
            d["children"],
            json!(["mari0/20261127T215720Z-s7-R-none-k02-nr"])
        );
        no_paths(&d);
        let fields: Vec<&Value> = d["effective_config"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["source"] == "legacy-argv")
            .collect();
        assert_eq!(fields.len(), 1);
        assert_eq!(
            (fields[0]["field"].clone(), fields[0]["value"].clone()),
            (json!("experience-since-fork"), json!(true))
        );
        assert_eq!(d["copy_commands"]["fork_tick"], 0);
        let e = call(&ctx(Role::Owner), "run.show", json!({"run": "mari0/nope"}));
        assert_eq!(e.error.unwrap().code, Code::NotFound);
    }

    #[test]
    fn show_human_run() {
        let d = ok(
            Role::Owner,
            "run.show",
            json!({"run": "sdlpop/20261128T104424Z-s3039323710"}),
        );
        no_paths(&d);
        assert_eq!(d["human"]["player_tag"], "second try");
        assert_eq!(d["stats"]["feedback_count"], 4);
        let modes: Vec<&Value> = d["effective_config"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["field"] == "mode")
            .map(|c| &c["source"])
            .collect();
        assert_eq!(modes, [&json!("header"), &json!("legacy-argv")]);
        assert_eq!(d["header"]["agent"], Value::Null);
    }

    /// A run with the run-settings fields: the sources come from the overrides, config.toml and the preset.
    #[test]
    fn show_new_style_sources() {
        let root = std::env::temp_dir().join(format!("pt-runs-synth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let game = root.join("synth");
        let run = game.join("runs/r1");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::copy(
            super::super::tests::fixtures().join("mari0/playtrace.toml"),
            game.join("playtrace.toml"),
        )
        .unwrap();
        let cfg = "mode = \"blind\"\n[memory]\nwrite = \"off\"\nshown = 3\n";
        let sha = crate::settings::config_sha(&parse_config(cfg.as_bytes(), "c").unwrap()).unwrap();
        std::fs::write(run.join("config.toml"), cfg).unwrap();
        let src = std::fs::read_to_string(
            super::super::tests::fixtures().join("mari0/runs/probe-ckB/trace.jsonl"),
        )
        .unwrap();
        let mut h: Value = serde_json::from_str(src.lines().next().unwrap()).unwrap();
        h["preset"] = json!("read");
        h["experience_window"] = json!("fork");
        h["memory"] = json!({"read": "on", "write": "free", "shown": 3, "notebook": "/Users/someone/runs/nb.jsonl"});
        h["config"] = json!({"file": "c.toml", "sha256": sha});
        h["overrides"] = json!([{"field": "memory.write", "config": "off", "flag": "free"}]);
        h.as_object_mut().unwrap().remove("parent");
        std::fs::write(run.join("trace.jsonl"), format!("{h}\n")).unwrap();
        let c = Ctx {
            role: Role::Owner,
            roots: Roots::new(&[game], &[]),
        };
        let e = call(&c, "run.show", json!({"run": "synth/r1"}));
        assert!(e.ok, "{}", e.text());
        let d = e.data.unwrap();
        assert_eq!(d["legacy"], false);
        let src_of = |f: &str| {
            d["effective_config"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["field"] == f)
                .map(|c| c["source"].as_str().unwrap().to_string())
        };
        for (f, s) in [
            ("mode", "file"),
            ("strict", "preset"),
            ("facts", "preset"),
            ("window", "default"),
            ("memory.read", "preset"),
            ("memory.write", "flag"),
            ("memory.shown", "file"),
        ] {
            assert_eq!(src_of(f).as_deref(), Some(s), "{f}");
        }
        assert_eq!(src_of("memory.notebook").as_deref(), Some("default"));
        let nb = d["effective_config"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["field"] == "memory.notebook")
            .unwrap();
        assert_eq!(nb["value"], "…/nb.jsonl");
        assert_eq!(d["header"]["memory"]["notebook"], "…/nb.jsonl");
        assert_eq!(d["config_sha256"], sha);
        assert_eq!(
            d["overrides"],
            json!([{"field": "memory.write", "config": "off", "flag": "free"}])
        );
        no_paths(&d);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The probe study's 56 runs against the real run dirs: deaths, steps and end tick against the study's own
    /// rows and ledger. Set PLAYTRACE_MARI0_DIR (the mari0 game dir) and PLAYTRACE_PROBE_DIR
    /// (the notes probe's run folder, with probe-rows.json and ledger.jsonl).
    #[test]
    #[ignore = "needs a local mari0 checkout with its run dirs, which CI does not have"]
    fn real_probe_deaths() {
        let game = std::env::var_os("PLAYTRACE_MARI0_DIR")
            .expect("set PLAYTRACE_MARI0_DIR to the mari0 game dir");
        let dir = std::env::var_os("PLAYTRACE_PROBE_DIR")
            .expect("set PLAYTRACE_PROBE_DIR to the notes probe's run folder");
        let roots = Roots::new(&[game.into()], &[]);
        let dir = std::path::PathBuf::from(dir);
        let rows: Vec<Value> =
            serde_json::from_str(&std::fs::read_to_string(dir.join("probe-rows.json")).unwrap())
                .unwrap();
        let ledger: Vec<Value> = std::fs::read_to_string(dir.join("ledger.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!((rows.len(), ledger.len()), (56, 56));
        let (mut deaths_ok, mut acts_ok, mut led_acts_ok, mut end_ok, mut missing) =
            (0, 0, 0, 0, 0);
        for (r, l) in rows.iter().zip(&ledger) {
            assert_eq!(
                (&r["arm"], &r["k"]),
                (&l["arm"], &l["k"]),
                "rows and ledger are aligned"
            );
            let Some(run) = roots.run_by_basename(l["run"].as_str().unwrap()) else {
                missing += 1;
                continue;
            };
            let s = derive(&run).unwrap().stats;
            let name = &run.name;
            let (d, a, e) = (
                r["deaths"].as_u64().unwrap(),
                r["acts"].as_u64().unwrap(),
                l["end_tick"].as_u64().unwrap(),
            );
            let (la, rd) = (l["acts"].as_u64().unwrap(), s.deaths.unwrap());
            deaths_ok += (rd == d) as usize;
            acts_ok += (s.steps as u64 == a) as usize;
            led_acts_ok += (s.steps as u64 == la) as usize;
            end_ok += (s.end_tick == e) as usize;
            if rd != d || s.steps as u64 != a || s.end_tick != e {
                println!(
                    "MISMATCH {name}: deaths {rd} vs rows {d}; steps {} vs rows {a} / ledger {la}; end_tick {} vs ledger {e}",
                    s.steps, s.end_tick
                );
            }
        }
        println!(
            "runs found {} of 56; deaths agree {deaths_ok}; steps = rows.acts {acts_ok}; steps = ledger.acts {led_acts_ok}; end_tick = ledger {end_ok}",
            56 - missing
        );
        assert_eq!(
            (missing, deaths_ok, acts_ok, led_acts_ok, end_ok),
            (0, 56, 56, 56, 56)
        );
    }

    /// A game's runs folder is also its workspace: the database, its log files and the locks folder sit beside the
    /// run directories. They are not runs, are not counted as skipped, and break neither the list nor `show`'s
    /// scan for children.
    #[test]
    fn api_scan_tolerates_workspace_files() {
        let ctx = super::super::tests::scratch_run("ws-files", &[]);
        let runs = std::env::temp_dir().join(format!(
            "pt-api-scratch-{}/ws-files/runs",
            std::process::id()
        ));
        for f in ["playtrace.db", "playtrace.db-wal", "playtrace.db-shm"] {
            std::fs::write(runs.join(f), b"SQLite format 3\0").unwrap();
        }
        std::fs::create_dir_all(runs.join("locks")).unwrap();
        std::fs::write(
            runs.join("locks/0123456789abcdef0123456789abcdef.lock"),
            b"",
        )
        .unwrap();
        let listed = call(&ctx, "runs.list", json!({"game": "ws-files"}));
        assert!(listed.ok, "{}", listed.text());
        let d = listed.data.unwrap();
        assert_eq!(ids(&d), ["ws-files/r1"]);
        assert_eq!(d["skipped"], 0);
        let shown = call(&ctx, "run.show", json!({"run": "ws-files/r1"}));
        assert!(shown.ok, "{}", shown.text());
    }
}
