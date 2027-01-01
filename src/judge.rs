//! `gruesight judge` (rubric + evidence bundle -> input folder -> judge plugin, k times) and `review-report`.

use crate::bundle;
use crate::config::{Game, JudgeConfig};
use crate::project::{self, Detail, Doc, Projection};
use crate::protocol::{Cap, DefectSeverity, Review, Score};
use anyhow::{Context, Result, bail};
use schemars::schema_for;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

// ---------------------------------------------------------------- rubrics

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum Version {
    Text(String),
    Int(i64),
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RubricProjection {
    Screenplay,
    Staging,
    Gameplay,
    Timeline,
    Storyboard,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rubric {
    pub aspect: String,
    version: Version,
    pub title: String,
    pub question: String,
    projection: RubricProjection,
    /// Check names whose failure in range caps the score at 3.
    #[serde(default)]
    pub caps: Vec<String>,
    pub not_assessable: String,
    #[serde(default)]
    pub look_for: Vec<String>,
    pub anchors: std::collections::BTreeMap<String, String>,
}

impl Rubric {
    fn version(&self) -> String {
        match &self.version {
            Version::Text(s) => s.clone(),
            Version::Int(i) => i.to_string(),
        }
    }
    fn projection(&self) -> Projection {
        match self.projection {
            RubricProjection::Screenplay => Projection::Screenplay,
            RubricProjection::Staging => Projection::Staging,
            RubricProjection::Gameplay => Projection::Gameplay,
            RubricProjection::Timeline => Projection::Timeline,
            RubricProjection::Storyboard => Projection::Storyboard,
        }
    }
}

macro_rules! builtin {
    ($($n:literal),*) => { &[$(($n, include_str!(concat!("../rubrics/", $n, ".toml")))),*] };
}
/// The core's starter rubrics; a game's `<game>/rubrics/<aspect>.toml` overrides one.
const BUILTIN: &[(&str, &str)] = builtin!(
    "story-dialogue",
    "staging-continuity",
    "mechanics-reason",
    "consequence-agency",
    "pacing",
    "difficulty",
    "ui-onboarding",
    "action-feel",
    "overall"
);

fn aspects(game: Option<&Game>) -> Vec<String> {
    let mut set: BTreeSet<String> = BUILTIN.iter().map(|b| b.0.to_string()).collect();
    if let Some(g) = game
        && let Ok(rd) = std::fs::read_dir(g.dir.join("rubrics"))
    {
        for e in rd.flatten() {
            if let Some(n) = e.file_name().to_string_lossy().strip_suffix(".toml") {
                set.insert(n.to_string());
            }
        }
    }
    set.into_iter().collect()
}

/// The rubric's TOML source and its parse.
fn load_rubric(game: &Game, aspect: &str) -> Result<(String, Rubric)> {
    let over = game.dir.join("rubrics").join(format!("{aspect}.toml"));
    let (text, origin) = if over.is_file() {
        (std::fs::read_to_string(&over)?, over.display().to_string())
    } else if let Some((_, t)) = BUILTIN.iter().find(|b| b.0 == aspect) {
        (t.to_string(), format!("built-in rubric {aspect}"))
    } else {
        bail!(
            "unknown aspect {aspect:?}; available: {}",
            aspects(Some(game)).join(" ")
        );
    };
    let r: Rubric = toml::from_str(&text).with_context(|| format!("parsing {origin}"))?;
    if r.aspect != aspect {
        bail!("{origin}: aspect is {:?}, expected {aspect:?}", r.aspect);
    }
    Ok((text, r))
}

// ---------------------------------------------------------------- judge

#[derive(Serialize, Deserialize)]
struct Summary {
    aspect: String,
    judge: String,
    model: Option<String>,
    rubric_version: String,
    range: [u64; 2],
    k: usize,
    valid: usize,
    invalid: usize,
    not_assessable: usize,
    scores: Vec<u8>,
    mean: Option<f64>,
    variance: Option<f64>,
    capped: usize,
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let dest = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &dest)?;
        } else {
            std::fs::copy(e.path(), &dest)?;
        }
    }
    Ok(())
}

pub struct JudgeArgs<'a> {
    pub run: &'a Path,
    pub aspect: &'a str,
    pub judge: &'a str,
    pub range: Option<&'a str>,
    pub k: usize,
    pub game: Option<&'a Path>,
    pub plugins: Option<&'a Path>,
}

/// Returns true if any review failed.
pub fn judge(a: &JudgeArgs) -> Result<bool> {
    let game = Game::for_run(a.run, a.game)?.with_plugins(a.plugins)?;
    let jc: &JudgeConfig = game.cfg.judges.get(a.judge).with_context(|| {
        let names: Vec<&str> = game.cfg.judges.keys().map(String::as_str).collect();
        format!(
            "unknown judge {:?}; configured: {}. Add `[judges.{}] cmd = [\"...\"]` to gruesight.toml",
            a.judge,
            if names.is_empty() { "(none)".into() } else { names.join(" ") },
            a.judge
        )
    })?;
    if jc.cmd.is_empty() {
        bail!("[judges.{}] cmd must not be empty", a.judge);
    }
    if a.k == 0 {
        bail!("--k must be >= 1");
    }
    let (rubric_text, rubric) = load_rubric(&game, a.aspect)?;
    let run = std::path::absolute(a.run)?;
    let doc = Doc::load(&run)?;
    let (from, to) = match a.range {
        Some(r) => bundle::parse_range(r)?,
        None => (0, doc.end),
    };
    if from > doc.end {
        bail!("tick {from} is past the end of the run (tick {})", doc.end);
    }
    let to = to.min(doc.end);

    // evidence bundle: reuse, or build
    let mut bdir = run.join("bundles").join(format!("{from}-{to}"));
    if !bdir.join("manifest.json").is_file() {
        let r = game.cfg.renderer();
        let o = bundle::Opts {
            from,
            to,
            frames_every: None,
            frames_at_events: r.frames.is_some(),
            audio: r.audio.is_some(),
            video: false,
        };
        bdir = bundle::run(&run, a.game, &o)?;
    }

    // projection
    let popts = project::Opts {
        from,
        to: Some(to),
        detail: Detail::Short,
    };
    let mut projection = project::project(&run, a.game, rubric.projection(), &popts)?;
    let storyboard = matches!(rubric.projection, RubricProjection::Storyboard);
    if storyboard {
        // the projection returns the path of the .md it wrote; its frames live at ../frames/<tick>.png
        let md = std::fs::read_to_string(projection.trim())
            .with_context(|| format!("reading storyboard {}", projection.trim()))?;
        projection = md.replace("](../frames/", "](bundle/frames/");
    }

    // input folder
    let dir = run.join("reviews").join(a.aspect);
    let input = dir.join("input");
    let _ = std::fs::remove_dir_all(&input);
    std::fs::create_dir_all(&input)?;
    copy_dir(&bdir, &input.join("bundle"))?;
    if storyboard {
        std::fs::create_dir_all(input.join("bundle/frames"))?;
        for (i, _) in projection.match_indices("](bundle/frames/") {
            let name: String = projection[i + 16..]
                .chars()
                .take_while(|c| *c != ')')
                .collect();
            let (src, dst) = (
                run.join("frames").join(&name),
                input.join("bundle/frames").join(&name),
            );
            if !dst.exists() && src.is_file() {
                std::fs::copy(&src, &dst)?;
            }
        }
    }
    let (caps, caps_note) = caps_in_range(&run, &rubric.caps, from, to);
    let mut ctx = json!({
        "aspect": a.aspect, "rubric_version": rubric.version(), "run": doc.id, "range": [from, to],
        "judge": {"name": a.judge, "model": jc.model}, "caps_in_range": caps,
    });
    if let Some(n) = caps_note {
        ctx["note"] = json!(n);
    }
    std::fs::write(
        input.join("context.json"),
        serde_json::to_string_pretty(&ctx)? + "\n",
    )?;
    std::fs::write(input.join("rubric.toml"), &rubric_text)?;
    std::fs::write(input.join("projection.md"), &projection)?;
    std::fs::write(
        input.join("review.schema.json"),
        serde_json::to_string_pretty(&schema_for!(Review))? + "\n",
    )?;
    std::fs::write(input.join("instructions.md"), instructions(&rubric, &ctx))?;

    // k judge runs
    let cap_names: Vec<String> = ctx["caps_in_range"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["check"].as_str().map(String::from))
        .collect();
    let mut s = Summary {
        aspect: a.aspect.into(),
        judge: a.judge.into(),
        model: jc.model.clone(),
        rubric_version: rubric.version(),
        range: [from, to],
        k: a.k,
        valid: 0,
        invalid: 0,
        not_assessable: 0,
        scores: vec![],
        mean: None,
        variance: None,
        capped: 0,
    };
    for i in 0..a.k {
        let base = dir.join(format!("{}-{i}", a.judge));
        let (raw, ok, err) = (
            base.with_extension("raw.json"),
            base.with_extension("json"),
            base.with_extension("error.txt"),
        );
        for p in [&raw, &ok, &err] {
            let _ = std::fs::remove_file(p);
        }
        match run_one(jc, i, &input, &raw, &ctx, &cap_names) {
            Ok(r) => {
                std::fs::write(&ok, serde_json::to_string_pretty(&r)? + "\n")?;
                s.valid += 1;
                s.capped += usize::from(r.capped.is_some());
                match r.score {
                    Score::Value(v) => s.scores.push(v),
                    Score::NotAssessable(_) => s.not_assessable += 1,
                }
            }
            Err(e) => {
                std::fs::write(&err, format!("{e:#}\n"))?;
                s.invalid += 1;
                eprintln!("{}: {e:#}", err.display());
            }
        }
    }
    if !s.scores.is_empty() {
        let n = s.scores.len() as f64;
        let mean = s.scores.iter().map(|&x| f64::from(x)).sum::<f64>() / n;
        s.mean = Some(mean);
        s.variance = Some(
            s.scores
                .iter()
                .map(|&x| (f64::from(x) - mean).powi(2))
                .sum::<f64>()
                / n,
        );
    }
    std::fs::write(
        dir.join(format!("{}-summary.json", a.judge)),
        serde_json::to_string_pretty(&s)? + "\n",
    )?;
    println!(
        "{} {} ticks {from}-{to}: {} valid, {} invalid, {} not assessable, scores {:?}{}{}",
        a.aspect,
        a.judge,
        s.valid,
        s.invalid,
        s.not_assessable,
        s.scores,
        s.mean.map(|m| format!(", mean {m:.2}")).unwrap_or_default(),
        if s.capped > 0 {
            format!(", {} capped by checks", s.capped)
        } else {
            String::new()
        },
    );
    Ok(s.invalid > 0)
}

/// Failing checks named in `caps` with findings in range: ([{check, findings: count}], note).
fn caps_in_range(run: &Path, caps: &[String], from: u64, to: u64) -> (Vec<Value>, Option<String>) {
    let Ok(text) = std::fs::read_to_string(run.join("checks.json")) else {
        return (
            vec![],
            Some("no checks.json: run `gruesight check` first; no check cap applied".into()),
        );
    };
    let Ok(report) = serde_json::from_str::<Value>(&text) else {
        return (
            vec![],
            Some("checks.json is unreadable; no check cap applied".into()),
        );
    };
    let out = report["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| {
            c["status"] == "fail"
                && c["name"]
                    .as_str()
                    .is_some_and(|n| caps.iter().any(|x| x == n))
        })
        .filter_map(|c| {
            let n = c["findings"]
                .as_array()?
                .iter()
                .filter(|f| f["tick"].as_u64().is_some_and(|t| (from..=to).contains(&t)))
                .count();
            (n > 0).then(|| json!({"check": c["name"], "findings": n}))
        })
        .collect();
    (out, None)
}

fn run_one(
    jc: &JudgeConfig,
    index: usize,
    input: &Path,
    out: &Path,
    ctx: &Value,
    cap_names: &[String],
) -> Result<Review> {
    let mut cmd = Command::new(&jc.cmd[0]);
    cmd.args(&jc.cmd[1..])
        .arg(input)
        .arg(out)
        .current_dir(input)
        .env("GRUESIGHT_REVIEW_INDEX", index.to_string());
    if let Some(m) = &jc.model {
        cmd.env("GRUESIGHT_JUDGE_MODEL", m);
    }
    let o = cmd
        .output()
        .with_context(|| format!("running judge {:?}", jc.cmd[0]))?;
    if !o.status.success() {
        bail!(
            "judge failed ({}):\n{}",
            o.status,
            String::from_utf8_lossy(&o.stderr).trim()
        );
    }
    let text = std::fs::read_to_string(out)
        .with_context(|| format!("judge exited 0 but wrote no review at {}", out.display()))?;
    let mut r: Review =
        serde_json::from_str(&text).context("review.json does not match review.schema.json")?;
    let want = |k: &str| ctx[k].clone();
    let got = json!({"aspect": r.aspect, "rubric_version": r.rubric_version, "run": r.run, "range": r.range, "judge": r.judge.name});
    for (k, w) in [
        ("aspect", want("aspect")),
        ("rubric_version", want("rubric_version")),
        ("run", want("run")),
        ("range", want("range")),
        ("judge", want("judge")["name"].clone()),
    ] {
        if got[k] != w {
            bail!("review field {k} is {} but context.json says {w}", got[k]);
        }
    }
    // The model must match when configured; otherwise the plugin may report what it ran.
    if let Some(m) = want("judge")["model"].as_str()
        && r.judge.model.as_deref() != Some(m)
    {
        bail!(
            "review judge.model is {:?} but the configured model is {m:?}",
            r.judge.model
        );
    }
    r.validate(&text)
        .map_err(|e| anyhow::anyhow!("invalid review: {e}"))?;
    r.capped = None;
    if let Score::Value(v) = r.score
        && v > 3
        && !cap_names.is_empty()
    {
        r.score = Score::Value(3);
        r.capped = Some(Cap {
            judge_score: v,
            checks: cap_names.to_vec(),
        });
    }
    Ok(r)
}

fn instructions(r: &Rubric, ctx: &Value) -> String {
    let mut s = String::new();
    let [from, to] = [&ctx["range"][0], &ctx["range"][1]];
    let _ = write!(
        s,
        "# Review task: {title} (`{aspect}`)\n\n\
You are an independent reviewer of a video game playtest. You judge only the run artifacts in this folder. You never see the player's reasoning or transcripts, and you must not guess at them: if the artifacts don't show it, it didn't happen. Judge ticks {from}..{to} of run `{run}`.\n\n\
## Question\n\n{question}\n\n## Look for\n\n",
        title = r.title,
        aspect = r.aspect,
        run = ctx["run"].as_str().unwrap_or(""),
        question = r.question.trim(),
    );
    for l in &r.look_for {
        let _ = writeln!(s, "- {l}");
    }
    s +=
        "\n## Scoring anchors\n\nScore 1..=5 (whole numbers). 2 and 4 sit between the anchors.\n\n";
    for (k, v) in &r.anchors {
        let _ = writeln!(s, "- **{k}**: {}", v.trim());
    }
    let _ = write!(
        s,
        "\n## Not assessable\n\n{}\n\nIf that applies, set `score` to the string \"not_assessable\" and say why in `summary`. Do not guess a number.\n\n",
        r.not_assessable.trim()
    );
    s += "## Check cap\n\nA failing automated check in range caps this aspect at 3 (the core applies the cap; still report what you see).\n";
    match ctx["caps_in_range"].as_array().filter(|c| !c.is_empty()) {
        Some(c) => {
            s += "Failing checks in this range:\n";
            for c in c {
                let _ = writeln!(
                    s,
                    "- `{}`: {} finding(s) (details in bundle/checks.json)",
                    c["check"].as_str().unwrap_or(""),
                    c["findings"]
                );
            }
        }
        None => s += "No capping check failures in this range.\n",
    }
    s += "\n## Evidence rules\n\n\
- List `defects` FIRST, then `strengths`, then the `score`. Write the JSON keys in that order.\n\
- Every defect either quotes verbatim text from `projection.md` or the bundle (`quote`) or gives an `evidence_ref`: a path inside this folder, e.g. `bundle/frames/120.png`. A defect with neither is rejected.\n\
- Give `tick` whenever you know it. `severity` is minor, major or critical.\n\
- Strengths follow the same evidence rules (quote, tick, evidence_ref).\n\
- Score against the anchors, from the defects and strengths you listed, not from overall impression.\n\n\
## Provenance\n\n\
Content is labelled by where it comes from: `game` (read from the running game), `derived` (computed from game state by a stated rule) or `authored` (the adapter author's judgement). In `projection.md` a `†` marks authored content (see its footnote); in `bundle/perception.jsonl` lines carry `source`, entities and ui carry `source` / `sources`, and trace events may carry `sources`. Lines and fields marked authored are the adapter author's words, not evidence of what the game shows: never cite them as game defects or strengths. Judge the game from game and derived content, the frames, the audio and the checks.\n\n\
## Output contract\n\n\
Output exactly one JSON object matching `review.schema.json`, with no prose and no code fences. The fields `aspect`, `rubric_version`, `judge`, `run` and `range` must equal the same fields in `context.json`. Leave `capped` out. Include `verdict` (one line) and `summary` (a short paragraph).\n\n\
## Files in this folder\n\n\
- `instructions.md`: this file.\n\
- `rubric.toml`: the rubric these instructions were written from.\n\
- `projection.md`: the run, written out as text for this aspect (the main evidence).\n\
- `review.schema.json`: JSON Schema of the review you output.\n\
- `context.json`: aspect, rubric version, run id, tick range, your judge identity, and failing checks in range.\n\
- `bundle/`: evidence for the range: `manifest.json` (lists every file), `trace.jsonl`, `perception.jsonl`, `layout.jsonl`, `checks.json`, `frames/<tick>.png`, `audio.wav` where present.\n";
    s
}

// ---------------------------------------------------------------- review-report

fn read_json<T: serde::de::DeserializeOwned>(p: &Path) -> Option<T> {
    serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
}

fn cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\n', '\r'], " ")
}

fn sorted_dir(p: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    v.sort();
    v
}

pub fn report(run: &Path) -> Result<String> {
    let doc = Doc::load(run)?;
    let reviews = run.join("reviews");
    let mut rows = String::new();
    let mut details = String::new();
    let mut reviewed: BTreeSet<String> = BTreeSet::new();
    for adir in sorted_dir(&reviews).into_iter().filter(|p| p.is_dir()) {
        let aspect = adir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let caps: Vec<Value> = read_json::<Value>(&adir.join("input/context.json"))
            .and_then(|c| c["caps_in_range"].as_array().cloned())
            .unwrap_or_default();
        let caps_txt = if caps.is_empty() {
            "none".to_string()
        } else {
            caps.iter()
                .map(|c| format!("{} ({})", c["check"].as_str().unwrap_or("?"), c["findings"]))
                .collect::<Vec<_>>()
                .join(", ")
        };
        for sp in sorted_dir(&adir) {
            let Some(judge) = sp
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix("-summary.json"))
            else {
                continue;
            };
            let Some(s) = read_json::<Summary>(&sp) else {
                continue;
            };
            reviewed.insert(aspect.clone());
            let revs: Vec<(String, Review)> = sorted_dir(&adir)
                .into_iter()
                .filter_map(|p| {
                    let stem = p.file_name()?.to_str()?.strip_suffix(".json")?.to_string();
                    let idx = stem.strip_prefix(judge)?.strip_prefix('-')?;
                    (!idx.is_empty() && idx.chars().all(|c| c.is_ascii_digit())).then_some(())?;
                    Some((stem, read_json::<Review>(&p)?))
                })
                .collect();
            let score = match (s.mean, s.valid) {
                (_, 0) => "no valid reviews".to_string(),
                (None, _) => "not assessable".to_string(),
                (Some(m), _) => format!(
                    "{m:.2} ± {:.2} (k={}{})",
                    s.variance.unwrap_or(0.0).sqrt(),
                    s.scores.len(),
                    if s.not_assessable > 0 {
                        format!(", {} not assessable", s.not_assessable)
                    } else {
                        String::new()
                    }
                ),
            };
            let mut defects: Vec<(DefectSeverity, String)> = vec![];
            for (_, r) in &revs {
                for d in &r.defects {
                    let text = d.quote.clone().unwrap_or_else(|| d.description.clone());
                    let line = match d.tick {
                        Some(t) => format!("`{}` {text}", doc.clock(t)),
                        None => text,
                    };
                    if !defects.iter().any(|(_, l)| *l == line) {
                        defects.push((d.severity, line));
                    }
                }
            }
            defects.sort_by_key(|d| std::cmp::Reverse(d.0));
            let top = if defects.is_empty() {
                "none".to_string()
            } else {
                defects
                    .iter()
                    .take(3)
                    .map(|(_, l)| l.as_str())
                    .collect::<Vec<_>>()
                    .join("<br>")
            };
            let _ = writeln!(
                rows,
                "| {aspect} | {judge} | {} | {}/{} | {} | {} | {} |",
                cell(&score),
                s.not_assessable,
                s.k,
                s.capped,
                top.replace('|', "\\|").replace('\n', " "),
                cell(&caps_txt)
            );
            let _ = writeln!(
                details,
                "## {aspect} ({judge}, ticks {}-{})\n",
                s.range[0], s.range[1]
            );
            if revs.is_empty() {
                let _ = writeln!(details, "No valid reviews.\n");
            }
            for (name, r) in &revs {
                let sc = match r.score {
                    Score::Value(v) => v.to_string(),
                    Score::NotAssessable(_) => "not assessable".into(),
                };
                let cap = r
                    .capped
                    .as_ref()
                    .map(|c| {
                        format!(
                            " (capped from {} by {})",
                            c.judge_score,
                            c.checks.join(", ")
                        )
                    })
                    .unwrap_or_default();
                let verdict = r
                    .verdict
                    .as_deref()
                    .map(|v| format!(" {v}."))
                    .unwrap_or_default();
                let _ = writeln!(
                    details,
                    "- **{name}**: {sc}{cap}.{verdict} {}",
                    r.summary.trim().replace('\n', " ")
                );
            }
            let _ = writeln!(details);
        }
    }
    let game = Game::for_run(run, None).ok();
    let mut out = format!("# Review report: run `{}`\n\n", doc.id);
    out += "| aspect | judge | score | not assessable | capped | top defects | check findings in range |\n|---|---|---|---|---|---|---|\n";
    out += &rows;
    for a in aspects(game.as_ref())
        .into_iter()
        .filter(|a| !reviewed.contains(a))
    {
        let _ = writeln!(out, "| {a} | - | not reviewed | - | - | - | - |");
    }
    out.push('\n');
    out += &details;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_rubrics_parse() {
        for (name, text) in BUILTIN {
            let r: Rubric = toml::from_str(text).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(&r.aspect, name);
            for k in ["1", "3", "5"] {
                assert!(r.anchors.contains_key(k), "{name}: anchor {k}");
            }
        }
    }
}
