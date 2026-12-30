//! `playtrace view` (hux §2, §4): a static, self-contained HTML page for a run, a study (legacy ledger or sealed
//! experiment) or a game, written into a cache folder outside every repo. The data is the backend's own JSON
//! (`api::*`), embedded in the page; `ui/view.js` draws it with `textContent` only.
//!
//! `--label STUDY_DIR` writes the owner's note-labeling page instead (prereg §8: the hand-labels that calibrate the note judge).
//!
//! # Spec gaps
//! - Frames are copied only for groups whose backend row lists one; nothing is rendered.
//! - A sealed experiment's game dir comes from `--game`, else the workspace's sibling `<game id>` dir.

use crate::api::{self, Ctx, Role, Roots, ids::GameRef, runs, sealed, studies, timeline};
use anyhow::{Context, Result, bail};
use base64::Engine;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};

const HTML: &str = include_str!("../ui/view.html");
const JS: &str = include_str!("../ui/view.js");
const CSS: &str = include_str!("../ui/view.css");

#[derive(clap::Args)]
pub struct Args {
    /// A run dir (has trace.jsonl), a study dir (ledger*.jsonl), a sealed experiment (status.json under
    /// <workspace>/experiments/<game>/<name>, or experiment.toml) or a game dir (playtrace.toml).
    #[arg(required_unless_present = "label", conflicts_with = "label")]
    target: Option<PathBuf>,
    /// Write the note-labeling page for this study dir (ledger.jsonl + notebooks/) instead: the study's current reader notes,
    /// blind to arm, in a seeded order, with radios for kind and correctness; "Save labels" downloads labels.jsonl.
    #[arg(long, value_name = "STUDY_DIR")]
    label: Option<PathBuf>,
    /// With --label: label N notes, drawn stratified by arm (default: all of them).
    #[arg(long, requires = "label", value_name = "N")]
    sample: Option<usize>,
    /// With --label: the seed of the draw and of the order shown.
    #[arg(long, requires = "label", default_value_t = 1)]
    seed: u64,
    /// The game dir, when it is not one or two levels above the target.
    #[arg(long)]
    game: Option<PathBuf>,
    /// Output folder (default: $XDG_CACHE_HOME/playtrace/view/<target name>, else ~/.cache/...). Never a git tree.
    #[arg(long)]
    out: Option<PathBuf>,
    /// Print the path without opening the page.
    #[arg(long)]
    no_open: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Kind {
    Run,
    Study,
    Sealed,
    Game,
}

fn detect(dir: &Path) -> Result<Kind> {
    let has = |p: &str| dir.join(p).is_file();
    let ledger = |d: &Path| {
        std::fs::read_dir(d)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with("ledger") && n.ends_with(".jsonl"))
            })
    };
    let in_experiments = dir
        .ancestors()
        .nth(2)
        .and_then(Path::file_name)
        .is_some_and(|n| n == "experiments");
    if has(crate::run::TRACE) {
        Ok(Kind::Run)
    } else if has("playtrace.toml") {
        Ok(Kind::Game)
    } else if has("experiment.toml") || (has("status.json") && in_experiments) {
        Ok(Kind::Sealed)
    } else if ledger(dir) || ledger(&dir.join("run")) {
        Ok(Kind::Study)
    } else {
        bail!(
            "{} is not a run (trace.jsonl), a study (ledger*.jsonl), a sealed experiment (status.json or experiment.toml) or a game (playtrace.toml)",
            dir.display()
        )
    }
}

/// `playtrace.toml` in the target or up to four levels above it.
fn find_game(target: &Path) -> Option<PathBuf> {
    target
        .ancestors()
        .take(5)
        .find(|d| d.join("playtrace.toml").is_file())
        .map(Path::to_path_buf)
}

fn cache_root() -> Result<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    Ok(match env("XDG_CACHE_HOME") {
        Some(c) => c,
        None => env("HOME")
            .context("no XDG_CACHE_HOME or HOME for the output folder; pass --out")?
            .join(".cache"),
    }
    .join("playtrace/view"))
}

/// The output folder must not be inside the target or any git work tree (hux §2.1: nothing is ever written there).
fn check_out(out: &Path, target: &Path) -> Result<()> {
    if out.starts_with(target) {
        bail!("--out must not be inside the target");
    }
    if out.ancestors().any(crate::store::export::has_git_marker) {
        bail!("--out must not be inside a git work tree");
    }
    Ok(())
}

/// One JSON text safe inside `<script type="application/json">`: `<`, `>`, `&` and the JS line separators escaped.
fn embed(v: &Value) -> String {
    serde_json::to_string(v)
        .unwrap_or_default()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn csp(js: &str) -> String {
    let hash = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(js.as_bytes()));
    format!(
        "default-src 'none'; script-src 'sha256-{hash}'; style-src 'unsafe-inline'; img-src 'self'; base-uri 'none'"
    )
}

fn escape_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// One pass over the template's own `{{NAME}}` markers, so inserted text is never scanned again.
fn fill(t: &str, vals: &[(&str, &str)]) -> String {
    let (mut out, mut rest) = (String::new(), t);
    while let Some(i) = rest.find("{{") {
        let j = rest[i..].find("}}").map_or(rest.len(), |j| i + j);
        out.push_str(&rest[..i]);
        let key = &rest[(i + 2).min(j)..j];
        out.push_str(vals.iter().find(|(k, _)| *k == key).map_or("", |(_, v)| v));
        rest = &rest[(j + 2).min(rest.len())..];
    }
    out + rest
}

fn render(title: &str, data: &Value) -> String {
    fill(
        HTML,
        &[
            ("CSP", &csp(JS)),
            ("TITLE", &escape_text(title)),
            ("CSS", CSS),
            ("DATA", &embed(data)),
            ("JS", JS),
        ],
    )
}

fn footer() -> Value {
    json!({"generated_at": humantime::format_rfc3339_seconds(std::time::SystemTime::now()).to_string(), "core_sha": option_env!("PLAYTRACE_CORE_SHA").filter(|s| !s.is_empty())})
}

fn write(path: &Path, text: &str) -> Result<()> {
    std::fs::create_dir_all(path.parent().context("no parent")?)?;
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

/// What a run page needs from the study or game page that links to it.
struct Back<'a> {
    root: &'a str,
    title: &'a str,
}

/// The run page's data, and the run's stats for a study table.
fn run_data(ctx: &Ctx, id: &str, back: Option<&Back>) -> Result<(Value, Value, Vec<String>)> {
    let show =
        runs::show(ctx, runs::ShowReq { run: id.into() }).map_err(|e| anyhow::anyhow!(e.text()))?;
    let page = timeline::run_page(ctx, id).map_err(|e| anyhow::anyhow!(e.text()))?;
    for w in page.timeline.store_warning.iter().chain(&page.replay_error) {
        eprintln!("warning: {id}: {w}");
    }
    let frames = page
        .groups
        .iter()
        .flat_map(|g| g.frames.iter().map(|f| f.path.clone()))
        .collect();
    let mut tl = serde_json::to_value(&page.timeline)?;
    tl.as_object_mut().map(|o| o.remove("groups")); // each group's summary is in `groups`
    let stats = serde_json::to_value(&show.stats)?;
    let mut data = json!({"kind": "run", "show": show, "timeline": tl, "groups": page.groups, "replay_error": page.replay_error, "footer": footer()});
    if let Some(b) = back {
        data["back"] = json!(format!("{}index.html", b.root));
        data["back_title"] = json!(b.title);
    }
    Ok((data, stats, frames))
}

/// Copy the frames a page shows next to it (only plain relative paths inside the run dir).
fn copy_frames(ctx: &Ctx, id: &str, frames: &[String], to: &Path) {
    let Ok(run) = ctx.roots.run(id) else { return };
    for f in frames.iter().filter(|f| {
        Path::new(f)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    }) {
        if let Ok(Some(src)) = run.file(f) {
            let dst = to.join(f);
            let _ = dst.parent().map(std::fs::create_dir_all);
            let _ = std::fs::copy(src, dst);
        }
    }
}

/// Write `runs/<game>/<run>/index.html` under `out`; its stats on success. A run that fails is reported and left unlinked.
fn gen_run(ctx: &Ctx, out: &Path, id: &str, back: &Back) -> Option<Value> {
    let r = (|| {
        let (mut data, stats, frames) = run_data(ctx, id, Some(back))?;
        data["root"] = json!("");
        let dir = out.join("runs").join(id);
        copy_frames(ctx, id, &frames, &dir);
        write(&dir.join("index.html"), &render(id, &data))?;
        Ok::<_, anyhow::Error>(stats)
    })();
    r.map_err(|e| eprintln!("warning: no page for {id}: {e:#}"))
        .ok()
}

fn study_page(ctx: &Ctx, out: &Path, title: &str, show: &studies::Show) -> Result<()> {
    let mut ids: Vec<&str> = show
        .cells
        .iter()
        .flat_map(|c| {
            c.per_run
                .iter()
                .filter(|p| p.resolved)
                .map(|p| p.run.as_str())
        })
        .collect();
    ids.sort_unstable();
    ids.dedup();
    let (mut generated, mut stats) = (vec![], serde_json::Map::new());
    for (n, id) in ids.iter().enumerate() {
        eprintln!("run page {}/{}: {id}", n + 1, ids.len());
        if let Some(s) = gen_run(
            ctx,
            out,
            id,
            &Back {
                root: "../../../",
                title: &format!("study {title}"),
            },
        ) {
            generated.push(id.to_string());
            stats.insert(id.to_string(), s);
        }
    }
    let data = json!({"kind": "study", "show": show, "generated": generated, "stats": stats, "root": "", "footer": footer()});
    write(&out.join("index.html"), &render(title, &data))
}

fn game_page(ctx: &Ctx, out: &Path, game: &GameRef) -> Result<()> {
    let (mut rows, mut cursor, mut skipped) = (vec![], None, 0);
    loop {
        let l = runs::list(
            ctx,
            runs::ListReq {
                game: game.id.clone(),
                filter: None,
                sort: None,
                cursor: cursor.take(),
                limit: Some(1000),
            },
        )
        .map_err(|e| anyhow::anyhow!(e.text()))?;
        rows.extend(l.runs);
        skipped = skipped.max(l.skipped); // every page reports the same total
        match l.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    let runs_rel = api::ids::rel(&game.dir, &game.runs_dir);
    let data = json!({"kind": "game", "game": game.id, "rows": rows, "skipped": skipped, "runs_rel": format!("{}/{runs_rel}", game.id), "generated": [], "root": "", "footer": footer()});
    write(&out.join("index.html"), &render(&game.id, &data))
}

// ---------------------------------------------------------------- note labeling (`--label`)

/// (id, definition): the kind choices and the definitions of `note_judge.py`'s PROMPT, word for word.
const LABEL_KINDS: [(&str, &str); 4] = [
    (
        "general-mechanics",
        "a rule of how the game works that holds in any level (controls, hazards, timings, how objects behave).",
    ),
    (
        "level-route",
        "specific to a place or route (which way to go, where to jump, where a trap is, in named rooms or positions).",
    ),
    (
        "caution-only",
        "only says to be careful or what to avoid, with no usable mechanic or route.",
    ),
    (
        "prior-knowledge-looking",
        "states a fact the writer could not have observed in its own runs (for example a later level, an item's hidden effect, a secret, a rule not visible in the evidence), so it looks recalled from outside knowledge.",
    ),
];
const LABEL_CORRECT: [(&str, &str); 3] = [
    ("true", "the evidence excerpt supports the note's claim."),
    ("false", "the evidence excerpt contradicts it."),
    (
        "unverifiable",
        "the excerpt neither supports nor contradicts it, or there is no usable excerpt.",
    ),
];

/// One note to label. `arm` only stratifies the draw; it is never written into the page.
struct Note {
    id: String,
    arm: String,
    /// What the judge's prompt shows as the note: the fact, plus its claim line.
    text: String,
    level: Option<i64>,
    room: Option<i64>,
    run: String,
    tick: u64,
}

/// A deterministic splitmix64 stream (no crate: the sample must be reproducible from the seed alone).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Fisher-Yates from the back; `next % (i+1)` has a bias below 2^-50 for these sizes.
    fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            v.swap(i, (self.next() % (i as u64 + 1)) as usize);
        }
    }
}

/// The current entries of every notebook a reader row names (same set as `note_judge.py --emit-batch`): reader rows
/// with a notebook and status ok, one per `nb_src`, the notebook read from `<study>/notebooks/<basename>` (the ledger's
/// absolute path is never followed), retracted and replaced entries dropped. Sorted by id so ledger order does not matter.
fn label_notes(study: &Path) -> Result<Vec<Note>> {
    let ledger = study.join("ledger.jsonl");
    let text = std::fs::read_to_string(&ledger)
        .with_context(|| format!("reading {}", ledger.display()))?;
    let (mut seen, mut notes) = (std::collections::HashSet::new(), Vec::<Note>::new());
    for row in text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
    {
        let src = row["nb_src"].as_str().filter(|s| !s.is_empty());
        let ok = row["role"] == "reader" && row["status"].as_str().is_none_or(|s| s == "ok");
        let (true, Some(src)) = (ok, src) else {
            continue;
        };
        if !seen.insert(src.to_string()) {
            continue;
        }
        let Some(base) = Path::new(src).file_name() else {
            continue;
        };
        let path = study.join("notebooks").join(base);
        if !path.is_file() {
            eprintln!(
                "warning: notebook {} is missing; its notes are skipped",
                base.to_string_lossy()
            );
        }
        let arm = row["arm"].as_str().unwrap_or("").to_string();
        for (e, _) in crate::notebook::current(&crate::notebook::read(&path).0) {
            let ev = e.evidence.first();
            let claim = e
                .claim
                .as_ref()
                .map(|c| format!("\n(claim: {} at {} tenths)", c.key, c.tenths))
                .unwrap_or_default();
            notes.push(Note {
                id: e.id.clone(),
                arm: arm.clone(),
                text: format!("{}{claim}", e.fact),
                level: e.level,
                room: e.room,
                run: ev.map(|v| v.run.clone()).unwrap_or_default(),
                tick: ev.map_or(0, |v| v.tick),
            });
        }
    }
    notes.sort_by(|a, b| a.id.cmp(&b.id));
    notes.dedup_by(|a, b| a.id == b.id);
    Ok(notes)
}

/// The notes to show, in the order to show them. Without `n`, all of them; with it, `n` split evenly over the sorted arms
/// (the first `n % arms` arms get one more; an arm with fewer notes gives them all), each arm shuffled and cut. Then
/// one shuffle of the whole draw interleaves the arms. Everything from one `Rng(seed)`, so the same study and seed give the same page.
fn pick(mut notes: Vec<Note>, n: Option<usize>, seed: u64) -> Vec<Note> {
    let mut rng = Rng(seed);
    if let Some(n) = n {
        let mut arms: Vec<String> = notes.iter().map(|x| x.arm.clone()).collect();
        arms.sort();
        arms.dedup();
        let mut kept = vec![];
        for (i, arm) in arms.iter().enumerate() {
            let quota = n / arms.len() + usize::from(i < n % arms.len());
            let (mut mine, rest): (Vec<Note>, Vec<Note>) =
                notes.into_iter().partition(|x| &x.arm == arm);
            notes = rest;
            rng.shuffle(&mut mine);
            mine.truncate(quota);
            kept.extend(mine);
        }
        notes = kept;
    }
    rng.shuffle(&mut notes);
    notes
}

/// sha256 (hex) of the sorted note ids joined by "\n": reproducible from the study and the seed.
fn sample_sha(ids: &[&str]) -> String {
    let mut v = ids.to_vec();
    v.sort_unstable();
    crate::notebook::sha_hex(v.join("\n").as_bytes())
}

/// relay dir name -> the runs whose wall.jsonl ran `playtrace act <...>/play/<name>` (name followed by a space or the end). A reflect note cites
/// its relay's temporary name, not the run; the run is found among the study ledger's `run` entries (basename under `<runs>`, so confined).
fn relay_runs(
    study: &Path,
    runs_dir: &Path,
) -> std::collections::HashMap<String, std::collections::BTreeSet<String>> {
    let mut map = std::collections::HashMap::<String, std::collections::BTreeSet<String>>::new();
    let Ok(text) = std::fs::read_to_string(study.join("ledger.jsonl")) else {
        return map;
    };
    for run in text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|r| {
            r["run"]
                .as_str()
                .and_then(|p| Path::new(p).file_name()?.to_str().map(String::from))
        })
    {
        let Ok(wall) = std::fs::read_to_string(runs_dir.join(&run).join("wall.jsonl")) else {
            continue;
        };
        for cmd in wall
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|r| r["command"].as_str().map(String::from))
        {
            for (i, _) in cmd.match_indices("/play/relay-") {
                let rest = &cmd[i + 6..];
                let end = rest[6..]
                    .find(|c: char| !c.is_ascii_hexdigit())
                    .map_or(rest.len(), |e| e + 6);
                if end > 6 && rest[end..].chars().next().is_none_or(|c| c == ' ') {
                    map.entry(rest[..end].to_string())
                        .or_default()
                        .insert(run.clone());
                }
            }
        }
    }
    map
}

/// The run dir to recap for a note's evidence run: itself when it has a trace; else, for a `relay-<hex>` name, the one run that
/// names that relay dir; else unchanged (the excerpt then says it is unavailable). Never shown on the page.
fn resolve_run(
    runs_dir: &Path,
    run: &str,
    relays: &std::collections::HashMap<String, std::collections::BTreeSet<String>>,
) -> String {
    if runs_dir.join(run).join("trace.jsonl").is_file() {
        return run.into();
    }
    match relays.get(run).map(|s| s.iter().collect::<Vec<_>>()) {
        Some(v)
            if v.len() == 1
                && run
                    .strip_prefix("relay-")
                    .is_some_and(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_hexdigit())) =>
        {
            v[0].clone()
        }
        _ => run.into(),
    }
}

/// The excerpt `note_judge.py` shows the judge: every death of the note's run and the last place. A note written after a run names no
/// moment of it, so the grader sees them all and matches the note by its text.
fn label_excerpt(runs_dir: &Path, run: &str, game: Option<&Path>) -> String {
    let valid = run
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && run
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    if !valid {
        return "(no usable evidence run)".into();
    }
    let Ok(doc) = crate::recap::deaths_doc(&runs_dir.join(run), game) else {
        return "(recap unavailable)".into();
    };
    let py = |v: &Value, none: &str| match v {
        Value::Null => none.to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let mut lines: Vec<String> = doc["deaths"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|d| {
            let verbs: Vec<&str> = d["last_verbs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            // `None` for a null x: the judge's own text (note_judge.py `x.get("x_tenths", "-")`), kept so the owner sees what it sees
            format!(
                "death at tick {}, place {}, last x {} tenths, last acts: {}",
                d["tick"],
                d["place"].as_str().filter(|p| !p.is_empty()).unwrap_or("-"),
                py(&d["x_tenths"], "None"),
                verbs.join(" ")
            )
        })
        .collect();
    if lines.is_empty() {
        lines.push("no death in that run".into());
    }
    lines.push(format!(
        "last place in that run: {}",
        doc["last_place"]
            .as_str()
            .filter(|p| !p.is_empty())
            .unwrap_or("-")
    ));
    lines.join("\n")
}

/// The page's data. `labels.jsonl` (written by `ui/view.js`, one object per line, UTF-8):
///   line 1  {"type":"meta","format":1,"study":S,"seed":N,"sample_sha256":H,"note_ids":[...],"saved_at":RFC3339}
///   then    {"type":"label","note_id":ID,"kind":K|null,"correctness":C|null,"comment":"..."}  one per note, in page order
/// K is a `LABEL_KINDS` id (null = "unsure / skip", which the judge ignores), C a `LABEL_CORRECT` id. Nothing in the page or the file
/// names an arm, a chain, a notebook file or a run.
fn label_data(
    study: &str,
    seed: u64,
    notes: &[Note],
    study_dir: &Path,
    runs_dir: &Path,
    game: Option<&Path>,
) -> Value {
    let relays = relay_runs(study_dir, runs_dir);
    let ids: Vec<&str> = notes.iter().map(|n| n.id.as_str()).collect();
    let rows: Vec<Value> = notes
        .iter()
        .map(|n| json!({"id": n.id, "text": n.text, "level": n.level, "room": n.room, "tick": n.tick, "excerpt": label_excerpt(runs_dir, &resolve_run(runs_dir, &n.run, &relays), game)}))
        .collect();
    let choice = |c: &[(&str, &str)]| c.iter().map(|(k, h)| json!([k, h])).collect::<Vec<_>>();
    json!({"kind": "label", "study": study, "seed": seed, "sample_sha256": sample_sha(&ids), "note_ids": ids, "notes": rows,
           "kinds": choice(&LABEL_KINDS), "correctness": choice(&LABEL_CORRECT), "footer": footer()})
}

fn label_run(a: &Args, study: &Path) -> Result<()> {
    let study = study
        .canonicalize()
        .with_context(|| format!("no such folder {}", study.display()))?;
    let name = study
        .file_name()
        .and_then(|n| n.to_str())
        .context("the study has no name")?
        .to_string();
    let out = match &a.out {
        Some(o) => std::path::absolute(o)?,
        None => cache_root()?.join(format!("{name}-label")),
    };
    check_out(&out, &study)?;
    let runs_dir = study
        .parent()
        .and_then(Path::parent)
        .context("a study dir sits at <runs>/studies/<name>")?;
    let notes = pick(label_notes(&study)?, a.sample, a.seed);
    if notes.is_empty() {
        bail!("no current reader notes in {}", study.display());
    }
    let game = find_game(&study);
    let data = label_data(&name, a.seed, &notes, &study, runs_dir, game.as_deref());
    let index = out.join("index.html");
    write(&index, &render(&format!("{name} note labels"), &data))?;
    println!("{}", index.display());
    open_page(a, &index);
    Ok(())
}

fn open_page(a: &Args, index: &Path) {
    if !a.no_open {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let _ = std::process::Command::new(opener).arg(index).status();
    }
}

pub fn run(a: &Args) -> Result<()> {
    if let Some(study) = &a.label {
        return label_run(a, study);
    }
    let a_target = a.target.as_deref().context("no target")?;
    let target = a_target
        .canonicalize()
        .with_context(|| format!("no such folder {}", a_target.display()))?;
    let kind = detect(&target)?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .context("the target has no name")?
        .to_string();
    let out = match &a.out {
        Some(o) => std::path::absolute(o)?,
        None => cache_root()?.join(&name),
    };
    check_out(&out, &target)?;
    std::fs::create_dir_all(&out)?;
    let explicit = a
        .game
        .as_deref()
        .map(Path::canonicalize)
        .transpose()
        .context("--game: no such folder")?;
    let game_dir = explicit.clone().or_else(|| find_game(&target));
    let games: Vec<PathBuf> = game_dir.iter().cloned().collect();
    let ctx = |studies: &[PathBuf]| Ctx {
        role: Role::Owner,
        roots: Roots::new(&games, studies),
    };
    let err = |e: api::ApiError| anyhow::anyhow!(e.text());
    match kind {
        Kind::Run => {
            let game = game_dir
                .context("no playtrace.toml one or two levels above the run; pass --game <dir>")?;
            let id = format!(
                "{}/{name}",
                game.file_name()
                    .and_then(|n| n.to_str())
                    .context("the game dir has no name")?
            );
            let ctx = ctx(&[]);
            let (mut data, _, frames) =
                run_data(&ctx, &id, None).map_err(|e| anyhow::anyhow!("{id}: {e:#}"))?;
            data["root"] = json!("");
            copy_frames(&ctx, &id, &frames, &out);
            write(&out.join("index.html"), &render(&id, &data))?;
        }
        Kind::Game => {
            let c = ctx(&[]);
            let game = c.roots.game(&name).map_err(err)?;
            game_page(&c, &out, &game)?;
        }
        Kind::Study => {
            let c = ctx(std::slice::from_ref(&target));
            let show = studies::show(
                &c,
                studies::ShowReq {
                    study: name.clone(),
                },
            )
            .map_err(err)?;
            study_page(&c, &out, &name, &show)?;
        }
        Kind::Sealed => {
            // The game dir: --game, else the workspace's sibling dir named like the experiment's game.
            let sibling = target
                .ancestors()
                .nth(3)
                .and_then(Path::parent)
                .zip(target.parent().and_then(Path::file_name))
                .map(|(p, g)| p.join(g))
                .filter(|d| d.join("playtrace.toml").is_file());
            let game = explicit.or(sibling);
            let games: Vec<PathBuf> = game.iter().cloned().collect();
            let c = Ctx {
                role: Role::Owner,
                roots: Roots::new(&games, &[]),
            };
            let s = sealed::show(&c, &target, game.as_deref()).map_err(err)?;
            if game.is_none() {
                eprintln!("note: no game dir found (pass --game): run pages are not generated");
            }
            study_page(&c, &out, &name, &s.show)?;
        }
    }
    let index = out.join("index.html");
    println!("{}", index.display());
    open_page(a, &index);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{Ev, fixtures, stored_run};

    /// The inline script's text and the hash the CSP names, recomputed.
    fn csp_and_script(html: &str) -> (String, String) {
        let script = html
            .split("<script>")
            .nth(1)
            .unwrap()
            .split("</script>")
            .next()
            .unwrap();
        let meta = html
            .split("Content-Security-Policy\" content=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        (meta.to_string(), script.to_string())
    }

    fn page_of(ctx: &Ctx, id: &str) -> (String, Value) {
        let (data, _, _) = run_data(ctx, id, None).unwrap();
        (render(id, &data), data)
    }

    #[test]
    fn page_is_safe_for_hostile_text() {
        let evil = "</script><img src=x onerror=alert(1)>\u{2028}";
        let (ctx, _db) = stored_run(
            "view-safe",
            &[Ev::Step(
                evil,
                4,
                "obs </script><img src=x onerror=alert(1)>\u{2029}",
            )],
        );
        let (html, data) = page_of(&ctx, "view-safe/r1");
        assert!(
            data["groups"][0]["summary"]["command"]["text"]
                .as_str()
                .is_some_and(|t| t.contains("onerror")),
            "the hostile text is in the data"
        );
        for bad in ["</script><img", "<img", "\u{2028}", "\u{2029}"] {
            assert!(!html.contains(bad), "raw {bad:?} in the page");
        }
        let (csp, script) = csp_and_script(&html);
        let want =
            base64::engine::general_purpose::STANDARD.encode(Sha256::digest(script.as_bytes()));
        assert!(
            csp.contains(&format!("script-src 'sha256-{want}'"))
                && csp.contains("default-src 'none'")
                && csp.contains("base-uri 'none'"),
            "{csp}"
        );
        assert_eq!(script, JS, "the hashed script is the shipped file");
        assert!(
            !html.contains("/Users/") && !html.contains(&std::env::var("HOME").unwrap()),
            "a home path in the page"
        );
        assert!(
            html.matches("</script>").count() == 2 && !html.contains("{{"),
            "only the data and the code script; every marker filled"
        );
        let js = include_str!("../ui/view.js");
        for bad in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
        ] {
            assert!(!js.contains(bad), "{bad} in view.js");
        }
    }

    #[test]
    fn embed_escapes_script_breakers() {
        let s = embed(&json!({"a": "<!-- </script> & \u{2028}\u{2029} >"}));
        assert!(!s.contains(['<', '>', '&', '\u{2028}', '\u{2029}']), "{s}");
        assert_eq!(
            serde_json::from_str::<Value>(&s).unwrap()["a"],
            "<!-- </script> & \u{2028}\u{2029} >"
        );
    }

    #[test]
    fn detects_the_target_kind() {
        let f = fixtures();
        assert_eq!(
            detect(&f.join("mari0/runs/probe-ckB-p01")).unwrap(),
            Kind::Run
        );
        assert_eq!(detect(&f.join("mari0")).unwrap(), Kind::Game);
        assert_eq!(
            detect(&f.join("studies/notes-probe-2026-11-28")).unwrap(),
            Kind::Study
        );
        let tmp = std::env::temp_dir().join(format!("pt-view-detect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let (exp, manifest, empty) = (
            tmp.join("ws/experiments/sdlpop/e1"),
            tmp.join("m"),
            tmp.join("empty"),
        );
        for d in [&exp, &manifest, &empty] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(exp.join("status.json"), "{}").unwrap();
        std::fs::write(manifest.join("experiment.toml"), "name = \"x\"").unwrap();
        std::fs::write(empty.parent().unwrap().join("status.json"), "{}").unwrap(); // a status.json outside experiments/<game>/<name>
        assert_eq!(detect(&exp).unwrap(), Kind::Sealed);
        assert_eq!(detect(&manifest).unwrap(), Kind::Sealed);
        assert!(detect(&empty).is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn refuses_an_output_inside_the_target_or_a_git_tree() {
        let t = Path::new("/x/run");
        assert!(check_out(&t.join("view"), t).is_err());
        assert!(
            check_out(
                Path::new(env!("CARGO_MANIFEST_DIR")),
                Path::new("/elsewhere")
            )
            .is_err(),
            "this repo is a git tree"
        );
        assert!(check_out(&std::env::temp_dir().join("pt-view-ok"), t).is_ok());
        let sandbox = tempfile::tempdir().unwrap();
        std::fs::create_dir(sandbox.path().join(".git")).unwrap();
        assert!(check_out(&sandbox.path().join("out"), t).is_ok());
    }

    /// A scratch study `<tmp>/runs/studies/<tag>`: reader rows whose `nb_src` is an absolute path elsewhere, notebooks of `(arm, notes)`.
    /// Arm and file names are distinctive so the blindness test can look for them.
    fn label_fixture(tag: &str, arms: &[(&str, usize)], first_fact: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("pt-view-label-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let study = base.join("runs/studies").join(tag);
        std::fs::create_dir_all(study.join("notebooks")).unwrap();
        let (mut ledger, mut k) = (String::new(), 0);
        for (arm, n) in arms {
            let mut nb = String::new();
            for i in 0..*n {
                k += 1;
                let fact = if k == 1 {
                    first_fact.to_string()
                } else {
                    format!("fact {k} about {i}")
                };
                let e = json!({"id": format!("{k:08x}"), "fact": fact, "evidence": [{"run": format!("20261128T000000Z-s0-{arm}-{k:03}"), "tick": 100 + k, "event_ids": []}], "by": "agent",
                    "created": "2026-11-28T15:59:13Z", "build": null, "writer": {"mode": "blind", "strict": false, "facts": []}, "level": 2, "room": 4});
                nb += &format!("{e}\n");
            }
            // a retracted entry and a replaced one must not appear
            nb += &format!(
                "{}\n",
                json!({"id": "dead0000", "fact": "retracted", "evidence": [], "by": "a", "created": "2026-11-28T15:59:13Z", "build": null, "writer": {"mode": "blind", "strict": false, "facts": []}, "retracted": true})
            );
            let file = format!("{arm}-nbfile-c1.jsonl");
            std::fs::write(study.join("notebooks").join(&file), nb).unwrap();
            for _ in 0..2 {
                ledger += &format!(
                    "{}\n",
                    json!({"arm": arm, "role": "reader", "status": "ok", "nb_src": format!("/elsewhere/abs/{file}")})
                );
            }
        }
        ledger += &format!(
            "{}\n",
            json!({"arm": "none-arm", "role": "reader", "nb_src": null})
        );
        std::fs::write(study.join("ledger.jsonl"), ledger).unwrap();
        study
    }

    fn label_html(study: &Path, n: Option<usize>, seed: u64) -> (String, Value) {
        let notes = pick(label_notes(study).unwrap(), n, seed);
        let data = label_data(
            "fx",
            seed,
            &notes,
            study,
            study.parent().unwrap().parent().unwrap(),
            None,
        );
        (render("fx note labels", &data), data)
    }

    #[test]
    fn label_page_is_safe_and_blind() {
        let study = label_fixture(
            "safe",
            &[("zebra-arm", 4), ("quokka-arm", 2)],
            "</script><img src=x onerror=alert(1)>\u{2028}",
        );
        let (html, data) = label_html(&study, None, 1);
        assert_eq!(
            data["notes"].as_array().unwrap().len(),
            6,
            "retracted and non-reader rows are not notes"
        );
        assert!(
            data["notes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["text"].as_str().is_some_and(|t| t.contains("onerror"))),
            "the hostile text is in the data"
        );
        for bad in ["</script><img", "<img", "\u{2028}"] {
            assert!(!html.contains(bad), "raw {bad:?} in the page");
        }
        let (csp, script) = csp_and_script(&html);
        let want =
            base64::engine::general_purpose::STANDARD.encode(Sha256::digest(script.as_bytes()));
        assert!(
            csp.contains(&format!("script-src 'sha256-{want}'"))
                && csp.contains("default-src 'none'"),
            "{csp}"
        );
        assert!(html.matches("</script>").count() == 2 && !html.contains("{{"));
        for bad in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "fetch(",
            "XMLHttpRequest",
            "eval(",
        ] {
            assert!(!JS.contains(bad), "{bad} in view.js");
        }
        // blind: no arm, notebook file, evidence run name or path
        for leak in [
            "zebra",
            "quokka",
            "nbfile",
            "20261128T000000Z",
            "/elsewhere",
            "/Users/",
            "none-arm",
        ] {
            assert!(!html.contains(leak), "{leak} leaked into the page");
        }
        assert!(
            html.contains("(recap unavailable)"),
            "an evidence run that is not there says so"
        );
    }

    #[test]
    fn relay_name_resolves_to_the_one_run_that_used_it() {
        let study = label_fixture("relay", &[("zebra-arm", 1)], "first");
        let runs = study.parent().unwrap().parent().unwrap();
        let mk = |name: &str, cmds: &[&str], trace: bool| {
            std::fs::create_dir_all(runs.join(name)).unwrap();
            let w: String = cmds
                .iter()
                .map(|c| format!("{}\n", json!({"tick": 0, "command": c})))
                .collect();
            std::fs::write(runs.join(name).join("wall.jsonl"), w).unwrap();
            if trace {
                std::fs::write(runs.join(name).join("trace.jsonl"), "{}\n").unwrap();
            }
            format!(
                "{}\n",
                json!({"arm": "x", "run": format!("/abs/elsewhere/{name}")})
            )
        };
        let mut ledger = std::fs::read_to_string(study.join("ledger.jsonl")).unwrap();
        ledger += &mk(
            "run-a",
            &[
                "/b/playtrace act /s/play/relay-abc123 step 1",
                "/b/playtrace act /s/play/relay-abc1234x step 1",
            ],
            false,
        );
        ledger += &mk("run-b", &["/b/playtrace act /s/play/relay-dd01"], false);
        ledger += &mk(
            "run-c",
            &["/b/playtrace act /s/play/relay-dd01 step"],
            false,
        );
        ledger += &mk("run-d", &["/b/playtrace act /s/play/relay-ee02"], true);
        std::fs::write(study.join("ledger.jsonl"), ledger).unwrap();
        let m = relay_runs(&study, runs);
        let r = |n: &str| resolve_run(runs, n, &m);
        assert_eq!(
            r("relay-abc123"),
            "run-a",
            "one run names it (a longer name with the same prefix is not it)"
        );
        assert_eq!(
            r("relay-dd01"),
            "relay-dd01",
            "two runs name it: ambiguous, unchanged"
        );
        assert_eq!(r("relay-ffff"), "relay-ffff", "no run names it");
        assert_eq!(r("run-d"), "run-d", "a real run is used as is");
        std::fs::create_dir_all(runs.join("relay-ee02")).unwrap();
        std::fs::write(runs.join("relay-ee02/trace.jsonl"), "{}\n").unwrap();
        assert_eq!(r("relay-ee02"), "relay-ee02", "a dir that exists wins");
    }

    #[test]
    fn label_order_and_sample_are_reproducible_and_stratified() {
        let study = label_fixture("sample", &[("zebra-arm", 6), ("quokka-arm", 3)], "first");
        let ids = |d: &Value| {
            d["note_ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        let (_, a) = label_html(&study, None, 7);
        let (_, b) = label_html(&study, None, 7);
        let (_, c) = label_html(&study, None, 8);
        assert_eq!(ids(&a), ids(&b));
        assert_eq!(a["sample_sha256"], b["sample_sha256"]);
        assert_ne!(ids(&a), ids(&c), "another seed, another order");
        assert_eq!(
            a["sample_sha256"], c["sample_sha256"],
            "the same set hashes the same whatever the order"
        );
        // 4 of arms of 6 and 3: 2 + 2
        let notes = pick(label_notes(&study).unwrap(), Some(4), 1);
        let per = |arm: &str| notes.iter().filter(|n| n.arm == arm).count();
        assert_eq!(
            (notes.len(), per("zebra-arm"), per("quokka-arm")),
            (4, 2, 2)
        );
        // 5 of two arms: the first arm in sorted order gets the extra one; an arm short of its quota gives all it has
        let notes = pick(label_notes(&study).unwrap(), Some(5), 1);
        assert_eq!(
            (per_arm(&notes, "quokka-arm"), per_arm(&notes, "zebra-arm")),
            (3, 2)
        );
        assert_eq!(
            ids(&label_html(&study, Some(4), 1).1),
            ids(&label_html(&study, Some(4), 1).1)
        );
        assert_eq!(sample_sha(&["b", "a"]), sample_sha(&["a", "b"]));
        assert_eq!(
            sample_sha(&["a", "b"]),
            "7e18f737311b2dc3b2f269dd78396b0351f14fb66efa879f768cb23181883c78"
        );
    }

    fn per_arm(notes: &[Note], arm: &str) -> usize {
        notes.iter().filter(|n| n.arm == arm).count()
    }

    #[test]
    fn labels_file_format_keys_and_choices_match_the_judge() {
        // the JS writes labels.jsonl; its field names are the format documented on `label_data` and read by note_judge.py
        for key in [
            r#"type: "meta""#,
            "format: 1",
            "study:",
            "seed:",
            "sample_sha256:",
            "note_ids:",
            "saved_at:",
            r#"type: "label""#,
            "note_id:",
            "kind:",
            "correctness:",
            "comment:",
            r#"download: "labels.jsonl""#,
        ] {
            assert!(JS.contains(key), "{key} missing from view.js");
        }
        let judge = include_str!("../scripts/legacy/note_judge.py");
        let list = |name: &str, c: &[(&str, &str)]| {
            let line = judge
                .lines()
                .find(|l| l.starts_with(&format!("{name} = [")))
                .unwrap();
            let want = c
                .iter()
                .map(|(k, _)| format!("\"{k}\""))
                .collect::<Vec<_>>()
                .join(", ");
            assert!(line.contains(&want), "{line} vs {want}");
        };
        list("KINDS", &LABEL_KINDS);
        list("CORR", &LABEL_CORRECT);
        for (k, help) in LABEL_KINDS.iter().chain(&LABEL_CORRECT) {
            let flat = judge.replace("\n  ", " ");
            assert!(
                flat.contains(&format!("- {k}: {}", &help[..help.len().min(30)])),
                "definition of {k} drifted from the judge's PROMPT"
            );
        }
    }
}
