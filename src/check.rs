//! Generic checks (oracles): replay a run, sample perceive/layout, flag what a player would see as wrong.
//!
//! Each check is a pure function over the samples and the trace. `playtrace check` writes
//! `checks.json` and `check_failed` events into the trace.

use crate::config::{CheckConfig, Game};
use crate::project::{Beat, Doc};
use crate::protocol::*;
use crate::run::{Run, Sample, read_jsonl};
use anyhow::{Result, bail};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Everything a check may read.
pub struct Ctx<'a> {
    pub doc: &'a Doc,
    pub hello: &'a Hello,
    pub cfg: &'a CheckConfig,
    pub samples: &'a [Sample],
}

impl Ctx<'_> {
    pub fn has_layout(&self) -> bool {
        self.samples.first().is_some_and(|s| s.layout.is_some())
    }

    /// Beats with ticks in (from, to].
    pub fn beats_between(&self, from: u64, to: u64) -> impl Iterator<Item = &Beat> {
        self.doc.beats.iter().filter(move |b| {
            b.ev.tick > from
                && b.ev.tick <= to
                && !matches!(b.ev.kind, EventKind::Core(_))
                && !b.is_experience()
        })
    }

    /// The player's entity: kind "lead" or "player", else id "lead"/"player".
    pub fn player<'s>(&self, s: &'s Sample) -> Option<&'s Entity> {
        player(&s.perception.entities)
    }
}

/// The player among `e`: kind "lead" or "player", else id "lead"/"player".
pub fn player(e: &[Entity]) -> Option<&Entity> {
    e.iter()
        .find(|e| e.kind == "lead" || e.kind == "player")
        .or_else(|| e.iter().find(|e| e.id == "lead" || e.id == "player"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// A defect.
    Fail,
    /// Worth a look; never fails the run (best-effort checks).
    Report,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub tick: u64,
    pub reason: String,
    /// The items involved (entities, layout items, events).
    pub evidence: Value,
}

pub struct Check {
    pub name: &'static str,
    pub description: &'static str,
    pub severity: Severity,
    pub needs_layout: bool,
    pub run: fn(&Ctx) -> Vec<Finding>,
}

pub const CHECKS: &[Check] = &[
    Check {
        name: "teleport",
        description: "an entity moves further than teleport_px between samples without a logged cut, retry or scene change",
        severity: Severity::Fail,
        needs_layout: false,
        run: teleport,
    },
    Check {
        name: "story_active",
        description: "a story-active character or the player vanishes from the screen without an actor_exit on record",
        severity: Severity::Fail,
        needs_layout: true,
        run: story_active,
    },
    Check {
        name: "entrances",
        description: "an actor_enter whose sprite appears in place instead of at a screen edge or a door, or is never drawn",
        severity: Severity::Fail,
        needs_layout: true,
        run: entrances,
    },
    Check {
        name: "overlap",
        description: "text boxes overlapping each other, or text sitting on the face of a sprite",
        severity: Severity::Fail,
        needs_layout: true,
        run: overlap,
    },
    Check {
        name: "contrast",
        description: "text whose foreground/background WCAG contrast ratio is below contrast_min",
        severity: Severity::Fail,
        needs_layout: true,
        run: contrast,
    },
    Check {
        name: "proportions",
        description: "a character's drawn height varies more than height_tolerance, or breaks a configured height ratio",
        severity: Severity::Fail,
        needs_layout: true,
        run: proportions,
    },
    Check {
        name: "objective_target",
        description: "the objective points at something neither on screen nor flagged by a marker",
        severity: Severity::Fail,
        needs_layout: false,
        run: objective_target,
    },
    Check {
        name: "banner",
        description: "a banner or prompt that appeared mid-scene is still up in a later scene",
        severity: Severity::Fail,
        needs_layout: true,
        run: banner,
    },
    Check {
        name: "dead_walk",
        description: "the player walks further than dead_walk_px with no standard event",
        severity: Severity::Fail,
        needs_layout: false,
        run: dead_walk,
    },
    Check {
        name: "stuck",
        description: "the player stays in one spot of one scene for stuck_s seconds with no standard event or dialogue",
        severity: Severity::Fail,
        needs_layout: false,
        run: stuck,
    },
    Check {
        name: "claims",
        description: "dialogue claims a count of things (\"forty people\") that differs from what is on screen (best effort)",
        severity: Severity::Report,
        needs_layout: false,
        run: claims,
    },
    Check {
        name: "coverage",
        description: "a drawn layout item or sound has no counterpart in perception (entities, text, ui, sounds)",
        severity: Severity::Fail,
        needs_layout: true,
        run: coverage,
    },
    Check {
        name: "hud_words",
        description: "HUD text with a design-note word (optional, todo, ...) or a prompt that names keys but not what they do",
        severity: Severity::Fail,
        needs_layout: false,
        run: hud_words,
    },
    Check {
        name: "hud_panels",
        description: "more than max_hud_panels HUD panels on screen at once",
        severity: Severity::Fail,
        needs_layout: true,
        run: hud_panels,
    },
    Check {
        name: "provenance",
        description: "an entity whose screen box is sourced from the game but differs from its drawn sprite by more than provenance_px (restated rather than read)",
        severity: Severity::Fail,
        needs_layout: true,
        run: provenance,
    },
    Check {
        name: "provenance_share",
        description: "game-sourced text lines that appear in no layout text, ui field or dialogue (the authored share is in checks.json)",
        severity: Severity::Report,
        needs_layout: true,
        run: provenance_share,
    },
];

#[derive(Serialize)]
struct CheckResult<'a> {
    name: &'a str,
    description: &'a str,
    severity: Severity,
    status: &'a str,
    skipped: Option<&'a str>,
    findings: Vec<Finding>,
}

/// Run the named checks (all if empty); write checks.json and check_failed events. Returns
/// whether any `fail` check found something.
pub fn run(dir: &Path, game_dir: Option<&Path>, only: &[String]) -> Result<bool> {
    for o in only {
        if !CHECKS.iter().any(|c| c.name == o) {
            let names: Vec<&str> = CHECKS.iter().map(|c| c.name).collect();
            bail!("unknown check {o:?}; checks: {}", names.join(" "));
        }
    }
    let selected: Vec<&Check> = CHECKS
        .iter()
        .filter(|c| only.is_empty() || only.iter().any(|o| o == c.name))
        .collect();
    let doc = Doc::load(dir)?;
    let game = Game::for_run(dir, game_dir)?;
    let cfg = &game.cfg.checks;
    let mut ticks: Vec<u64> = (0..=doc.end)
        .step_by(cfg.sample_every.max(1) as usize)
        .collect();
    ticks.extend(
        doc.beats
            .iter()
            .filter(|b| !b.is_experience())
            .map(|b| b.ev.tick)
            .filter(|t| *t <= doc.end),
    );
    ticks.push(doc.end);
    ticks.sort();
    ticks.dedup();
    let (run, replayed) = Run::replay_with(dir, &game, &ticks, true)?;
    let ctx = Ctx {
        doc: &doc,
        hello: &run.hello,
        cfg,
        samples: &replayed.observed,
    };

    let mut results = vec![];
    let mut failed = false;
    for c in &selected {
        if c.needs_layout && !ctx.has_layout() {
            results.push(CheckResult {
                name: c.name,
                description: c.description,
                severity: c.severity,
                status: "skipped",
                skipped: Some("adapter lacks the layout capability"),
                findings: vec![],
            });
            continue;
        }
        let findings = (c.run)(&ctx);
        let status = match (findings.is_empty(), c.severity) {
            (true, _) => "pass",
            (false, Severity::Fail) => "fail",
            (false, Severity::Report) => "report",
        };
        failed |= status == "fail";
        results.push(CheckResult {
            name: c.name,
            description: c.description,
            severity: c.severity,
            status,
            skipped: None,
            findings,
        });
    }
    run.abandon();

    let (lines, fields) = crate::provenance::share(replayed.observed.iter().map(|s| &s.perception));
    let provenance = crate::provenance::summary(&lines, &fields);
    let report = json!({
        "run": doc.id, "ticks": doc.end, "samples": ticks.len(), "config": cfg, "provenance": provenance, "checks": results,
    });
    std::fs::write(
        dir.join("checks.json"),
        serde_json::to_string_pretty(&report)? + "\n",
    )?;
    write_events(dir, &doc, &results)?;
    for r in &results {
        let extra = r.skipped.map(|s| format!(" ({s})")).unwrap_or_default();
        println!(
            "{:<14} {:<7} {}{extra}",
            r.name,
            r.status,
            if r.findings.is_empty() {
                String::new()
            } else {
                format!("{} finding(s)", r.findings.len())
            }
        );
        for f in r.findings.iter().take(3) {
            println!("    {} {}", doc.clock(f.tick), f.reason);
        }
    }
    let n = |c: &crate::provenance::Counts| {
        format!(
            "game {} derived {} authored {} unspecified {}",
            c.0[0], c.0[1], c.0[2], c.0[3]
        )
    };
    println!(
        "provenance: lines {}; entity fields {}; authored share {:.0}%",
        n(&lines),
        n(&fields),
        provenance["authored_share"].as_f64().unwrap_or(0.0) * 100.0
    );
    println!("wrote {}", dir.join("checks.json").display());
    Ok(failed)
}

/// Replace this run's check_failed events for the checks that ran with the new findings.
fn write_events(dir: &Path, doc: &Doc, results: &[CheckResult]) -> Result<()> {
    let path = dir.join("trace.jsonl");
    let ran: Vec<&str> = results
        .iter()
        .filter(|r| r.skipped.is_none())
        .map(|r| r.name)
        .collect();
    let mut trace: Vec<TraceRecord> = read_jsonl(&path)?;
    trace.retain(|r| {
        !matches!(r, TraceRecord::Event(e) if e.kind == EventKind::Core(CoreKind::CheckFailed)
        && e.data["check"].as_str().is_some_and(|c| ran.contains(&c)))
    });
    for r in results.iter().filter(|r| r.severity == Severity::Fail) {
        for f in &r.findings {
            trace.push(TraceRecord::Event(TraceEvent {
                tick: f.tick,
                t_ms: f.tick * 1000 / u64::from(doc.header.tick_rate),
                kind: EventKind::Core(CoreKind::CheckFailed),
                span: None,
                data: json!({"check": r.name, "reason": f.reason, "evidence": f.evidence}),
                sources: None,
            }));
        }
    }
    let mut text = String::new();
    for r in &trace {
        text += &serde_json::to_string(r)?;
        text.push('\n');
    }
    let tmp = dir.join("trace.jsonl.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

pub fn center(r: &Rect) -> (f64, f64) {
    (r.x + r.w / 2.0, r.y + r.h / 2.0)
}

/// Standard scene/fail/retry, or a game kind listed in teleport_exempt, excuses a jump.
fn excused(ctx: &Ctx, from: u64, to: u64) -> Option<String> {
    ctx.beats_between(from, to).find_map(|b| {
        let std = matches!(
            b.std,
            Some(
                StandardEvent::Scene { .. }
                    | StandardEvent::Fail { .. }
                    | StandardEvent::Retry { .. }
            )
        );
        let EventKind::Game(k) = &b.ev.kind else {
            return None;
        };
        (std || ctx.cfg.teleport_exempt.contains(k)).then(|| k.clone())
    })
}

fn teleport(ctx: &Ctx) -> Vec<Finding> {
    let mut out = vec![];
    let mut last: BTreeMap<&str, (u64, &Entity)> = BTreeMap::new();
    for s in ctx.samples {
        for e in &s.perception.entities {
            if let Some((t0, prev)) = last.get(e.id.as_str()) {
                let ((x0, y0), (x1, y1)) = (center(&prev.world), center(&e.world));
                let d = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
                if d > ctx.cfg.teleport_px && excused(ctx, *t0, s.tick).is_none() {
                    let who = e.name.as_deref().unwrap_or(&e.id);
                    out.push(Finding {
                        tick: s.tick,
                        reason: format!("{who} moved {d:.0} world units in {} ticks with no cut, retry or scene change", s.tick - t0),
                        evidence: json!({"entity": e.id, "from": {"tick": t0, "world": prev.world}, "to": {"tick": s.tick, "world": e.world}}),
                    });
                }
            }
        }
        for e in &s.perception.entities {
            last.insert(e.id.as_str(), (s.tick, e));
        }
    }
    out
}

// ---------------------------------------------------------------- helpers

/// Findings grouped by key: `add` makes one finding per key, `stretch` one per continuous
/// run of samples. Later hits only bump `evidence.samples` and `evidence.last_tick`.
#[derive(Default)]
struct Grouped {
    out: Vec<Finding>,
    idx: BTreeMap<String, usize>,
    live: BTreeSet<String>,
    hit: BTreeSet<String>,
}

impl Grouped {
    fn push(&mut self, key: String, tick: u64, make: impl FnOnce() -> (String, Value)) {
        let (reason, mut evidence) = make();
        evidence["samples"] = json!(1);
        evidence["last_tick"] = json!(tick);
        self.idx.insert(key, self.out.len());
        self.out.push(Finding {
            tick,
            reason,
            evidence,
        });
    }

    fn bump(&mut self, key: &str, tick: u64) {
        let f = &mut self.out[self.idx[key]];
        f.evidence["samples"] = json!(f.evidence["samples"].as_u64().unwrap_or(1) + 1);
        f.evidence["last_tick"] = json!(tick);
    }

    fn add(&mut self, key: String, tick: u64, make: impl FnOnce() -> (String, Value)) {
        if self.idx.contains_key(&key) {
            self.bump(&key, tick)
        } else {
            self.push(key, tick, make)
        }
    }

    fn stretch(&mut self, key: String, tick: u64, make: impl FnOnce() -> (String, Value)) {
        if self.live.contains(&key) {
            self.bump(&key, tick)
        } else {
            self.push(key.clone(), tick, make)
        }
        self.hit.insert(key);
    }

    /// Call after each sample: keys not hit in it close their stretch.
    fn end_sample(&mut self) {
        self.live = std::mem::take(&mut self.hit);
    }
}

fn who(e: &Entity) -> &str {
    e.name.as_deref().unwrap_or(&e.id)
}

fn is_actor(actor: &str, e: &Entity) -> bool {
    actor == e.id || e.name.as_deref() == Some(actor)
}

fn sprite<'a>(l: &'a LayoutResponse, entity: &str) -> Option<&'a LayoutItem> {
    l.items
        .iter()
        .find(|i| i.kind == LayoutKind::Sprite && i.entity.as_deref() == Some(entity))
}

fn is_text(i: &LayoutItem) -> bool {
    matches!(
        i.kind,
        LayoutKind::Label | LayoutKind::Prompt | LayoutKind::Panel
    )
}

fn screen_rect(ctx: &Ctx) -> Rect {
    Rect {
        x: 0.0,
        y: 0.0,
        w: f64::from(ctx.hello.screen.w),
        h: f64::from(ctx.hello.screen.h),
    }
}

fn overlap_area(a: &Rect, b: &Rect) -> f64 {
    let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
}

fn inside(inner: &Rect, outer: &Rect) -> bool {
    inner.x >= outer.x - 0.5
        && inner.y >= outer.y - 0.5
        && inner.x + inner.w <= outer.x + outer.w + 0.5
        && inner.y + inner.h <= outer.y + outer.h + 0.5
}

fn item_json(i: &LayoutItem) -> Value {
    json!({"id": i.id, "kind": i.kind, "box": i.rect, "text": i.text})
}

/// 'text' (or the id when it has none), for reasons.
fn label(i: &LayoutItem) -> String {
    format!(
        "'{}'",
        i.text.as_deref().filter(|t| !t.is_empty()).unwrap_or(&i.id)
    )
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    (n > 0).then(|| {
        if n % 2 == 1 {
            v[n / 2]
        } else {
            (v[n / 2 - 1] + v[n / 2]) / 2.0
        }
    })
}

/// Standard scene events as (tick, place), in order.
fn scenes(ctx: &Ctx) -> Vec<(u64, String)> {
    ctx.doc
        .beats
        .iter()
        .filter_map(|b| match &b.std {
            Some(StandardEvent::Scene { place, .. }) => Some((b.ev.tick, place.clone())),
            _ => None,
        })
        .collect()
}

fn scene_index(scenes: &[(u64, String)], tick: u64) -> usize {
    scenes.iter().filter(|(t, _)| *t <= tick).count()
}

fn scene_place(scenes: &[(u64, String)], tick: u64) -> &str {
    scene_index(scenes, tick)
        .checked_sub(1)
        .map_or("", |i| &scenes[i].1)
}

// ---------------------------------------------------------------- story_active

/// Whether the last standard actor_enter/actor_exit for `e` up to `tick` was an exit.
fn exited(ctx: &Ctx, e: &Entity, tick: u64) -> bool {
    ctx.doc
        .beats
        .iter()
        .filter(|b| b.ev.tick <= tick)
        .filter_map(|b| match &b.std {
            Some(StandardEvent::ActorEnter { actor, .. }) if is_actor(actor, e) => Some(false),
            Some(StandardEvent::ActorExit { actor, .. }) if is_actor(actor, e) => Some(true),
            _ => None,
        })
        .next_back()
        .unwrap_or(false)
}

fn story_active(ctx: &Ctx) -> Vec<Finding> {
    let screen = screen_rect(ctx);
    let mut g = Grouped::default();
    let mut last_seen: BTreeMap<&str, u64> = BTreeMap::new();
    for s in ctx.samples {
        let Some(l) = &s.layout else { continue };
        let player = ctx.player(s).map(|p| p.id.as_str());
        for e in &s.perception.entities {
            if e.story_active != Some(true) && Some(e.id.as_str()) != player {
                continue;
            }
            if sprite(l, &e.id).is_some_and(|i| overlap_area(&i.rect, &screen) > 0.0) {
                last_seen.insert(&e.id, s.tick);
            } else if !exited(ctx, e, s.tick) {
                g.stretch(e.id.clone(), s.tick, || {
                    let seen = last_seen.get(e.id.as_str());
                    let when = seen.map_or("never".to_string(), |t| format!("tick {t}"));
                    (
                        format!(
                            "{} must be on screen but is not drawn (last seen {when})",
                            who(e)
                        ),
                        json!({"entity": e.id, "last_seen": seen}),
                    )
                });
            }
        }
        g.end_sample();
    }
    g.out
}

// ---------------------------------------------------------------- entrances

/// Ticks after an actor_enter in which its sprite must show up.
const ENTRANCE_WINDOW: u64 = 60;

fn entrances(ctx: &Ctx) -> Vec<Finding> {
    let (screen, edge) = (screen_rect(ctx), ctx.cfg.edge_px);
    let mut out = vec![];
    for b in &ctx.doc.beats {
        let Some(StandardEvent::ActorEnter { actor, from }) = &b.std else {
            continue;
        };
        let t = b.ev.tick;
        let first = ctx
            .samples
            .iter()
            .filter(|s| s.tick >= t && s.tick <= t + ENTRANCE_WINDOW)
            .find_map(|s| {
                let l = s.layout.as_ref()?;
                s.perception
                    .entities
                    .iter()
                    .filter(|e| is_actor(actor, e))
                    .find_map(|e| sprite(l, &e.id).map(|i| (s.tick, l, e, i)))
            });
        match first {
            Some((tick, l, e, i)) => {
                let r = &i.rect;
                // Left/right within edge_px; top/bottom only when crossing it (floors often sit on the bottom edge).
                let at_edge = r.x <= edge
                    || r.x + r.w >= screen.w - edge
                    || r.y < 0.0
                    || r.y + r.h > screen.h;
                let marker = |f: &str| {
                    l.items.iter().any(|d| {
                        d.kind == LayoutKind::Scenery
                            && d.feature.as_deref() == Some(f)
                            && overlap_area(&d.rect, r) > 0.0
                    })
                };
                let (declared, geometry_ok) = (
                    marker("door") || marker("spawn"),
                    at_edge || marker("door") || marker("spawn"),
                );
                let from_s = from.as_deref().map(str::to_lowercase);
                // An edge claim must agree with the geometry; any other `from` is the adapter's word.
                let claimed_edge = from_s.as_deref().and_then(|f| {
                    ["left", "right", "top", "bottom"]
                        .into_iter()
                        .find(|n| f.contains(&format!("{n} edge")))
                        .map(|n| {
                            (
                                n,
                                match n {
                                    "left" => r.x <= edge,
                                    "right" => r.x + r.w >= screen.w - edge,
                                    "top" => r.y <= edge,
                                    _ => r.y + r.h >= screen.h - edge,
                                },
                            )
                        })
                });
                let reason = match claimed_edge {
                    _ if declared => None, // a declared door/spawner explains the appearance, whatever `from` says
                    Some((n, false)) => Some(format!(
                        "{} claims to enter from the {n} edge but appears at ({:.0},{:.0})",
                        who(e),
                        r.x,
                        r.y
                    )),
                    Some((_, true)) => None,
                    None if geometry_ok => None,
                    None if from_s.is_some() && ctx.cfg.entrances_trust_from => None, // vouched by `from`
                    None => Some(format!(
                        "{} appeared in place at ({:.0},{:.0})",
                        who(e),
                        r.x,
                        r.y
                    )),
                };
                if let Some(reason) = reason {
                    let evidence = json!({"entity": e.id, "enter_tick": t, "sprite": item_json(i), "from": from, "from_trusted": ctx.cfg.entrances_trust_from});
                    out.push(Finding {
                        tick,
                        reason,
                        evidence,
                    });
                }
            }
            // ponytail: a run that ends inside the window is not judged.
            None if ctx.doc.end >= t + ENTRANCE_WINDOW => out.push(Finding {
                tick: t,
                reason: format!("{actor} entered but was never drawn"),
                evidence: json!({"actor": actor, "enter_tick": t}),
            }),
            None => {}
        }
    }
    out
}

// ---------------------------------------------------------------- overlap

fn prefix(id: &str) -> Option<&str> {
    id.split_once(':').map(|p| p.0)
}

/// A label or prompt fully inside a panel is text on its panel.
fn on_panel(t: &LayoutItem, p: &LayoutItem) -> bool {
    t.kind != LayoutKind::Panel && p.kind == LayoutKind::Panel && inside(&t.rect, &p.rect)
}

fn overlap(ctx: &Ctx) -> Vec<Finding> {
    let mut g = Grouped::default();
    for s in ctx.samples {
        let Some(l) = &s.layout else { continue };
        let texts: Vec<&LayoutItem> = l.items.iter().filter(|i| is_text(i)).collect();
        for (n, a) in texts.iter().enumerate() {
            for b in &texts[n + 1..] {
                let same_widget = prefix(&a.id).is_some() && prefix(&a.id) == prefix(&b.id);
                if overlap_area(&a.rect, &b.rect) <= 4.0
                    || same_widget
                    || on_panel(a, b)
                    || on_panel(b, a)
                {
                    continue;
                }
                g.stretch(format!("{}|{}", a.id, b.id), s.tick, || {
                    (
                        format!("{} overlaps {}", label(a), label(b)),
                        json!({"items": [item_json(a), item_json(b)]}),
                    )
                });
            }
        }
        for t in texts.iter().filter(|t| t.kind != LayoutKind::Panel) {
            for sp in l.items.iter().filter(|i| i.kind == LayoutKind::Sprite) {
                let face = Rect {
                    h: sp.rect.h * ctx.cfg.face_fraction,
                    ..sp.rect
                };
                if overlap_area(&t.rect, &face) > 4.0 {
                    g.stretch(format!("{}|{}", t.id, sp.id), s.tick, || {
                        let who = sp.entity.as_deref().unwrap_or(&sp.id);
                        (
                            format!("{} sits on the face of {who}", label(t)),
                            json!({"items": [item_json(t), item_json(sp)], "face": face}),
                        )
                    });
                }
            }
        }
        g.end_sample();
    }
    g.out
}

// ---------------------------------------------------------------- contrast

/// WCAG 2 relative luminance of `[r, g, b, ..]` in 0..1.
fn luminance(c: &[f64]) -> Option<f64> {
    let [r, g, b, ..] = c else { return None };
    let lin = |v: f64| {
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    Some(0.2126 * lin(*r) + 0.7152 * lin(*g) + 0.0722 * lin(*b))
}

/// WCAG 2 contrast ratio, 1..21. Alpha is ignored (ponytail: a translucent bg is treated as
/// opaque; blend over what is behind it if that gives false alarms).
fn contrast_ratio(fg: &[f64], bg: &[f64]) -> Option<f64> {
    let (a, b) = (luminance(fg)?, luminance(bg)?);
    Some((a.max(b) + 0.05) / (a.min(b) + 0.05))
}

fn contrast(ctx: &Ctx) -> Vec<Finding> {
    let mut out = vec![];
    let mut seen = BTreeSet::new();
    for s in ctx.samples {
        let Some(l) = &s.layout else { continue };
        for i in &l.items {
            let (Some(text), Some(fg), Some(bg)) =
                (i.text.as_deref().filter(|t| !t.is_empty()), &i.fg, &i.bg)
            else {
                continue;
            };
            let Some(ratio) = contrast_ratio(fg, bg) else {
                continue;
            };
            if ratio < ctx.cfg.contrast_min && seen.insert((i.id.clone(), text.to_string())) {
                out.push(Finding {
                    tick: s.tick,
                    reason: format!(
                        "'{text}' ({}) has contrast {ratio:.2}:1, below {}",
                        i.id, ctx.cfg.contrast_min
                    ),
                    evidence: json!({"item": item_json(i), "fg": fg, "bg": bg, "ratio": ratio}),
                });
            }
        }
    }
    out
}

// ---------------------------------------------------------------- proportions

fn proportions(ctx: &Ctx) -> Vec<Finding> {
    // character name (fallback id) -> (kind, [(tick, drawn height)])
    let mut hs: BTreeMap<String, (String, Vec<(u64, f64)>)> = BTreeMap::new();
    for s in ctx.samples {
        let Some(l) = &s.layout else { continue };
        for i in l
            .items
            .iter()
            .filter(|i| i.kind == LayoutKind::Sprite && i.rect.h > 0.0)
        {
            let Some(id) = i.entity.as_deref() else {
                continue;
            };
            let e = s.perception.entities.iter().find(|e| e.id == id);
            let entry = hs
                .entry(e.map_or(id, who).to_string())
                .or_insert_with(|| (e.map(|e| e.kind.clone()).unwrap_or_default(), vec![]));
            entry.1.push((s.tick, i.rect.h));
        }
    }
    let mut out = vec![];
    for (name, (_, v)) in &hs {
        let Some(med) = median(v.iter().map(|x| x.1).collect()) else {
            continue;
        };
        let lo = v.iter().min_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
        let hi = v.iter().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
        if (hi.1 - lo.1) / med > ctx.cfg.height_tolerance {
            out.push(Finding {
                tick: lo.0.min(hi.0),
                reason: format!("{name} is drawn {:.0}px to {:.0}px tall (median {med:.0})", lo.1, hi.1),
                evidence: json!({"character": name, "min": {"tick": lo.0, "h": lo.1}, "median": med, "max": {"tick": hi.0, "h": hi.1}}),
            });
        }
    }
    let heights = |key: &str| -> Vec<(u64, f64)> {
        hs.iter()
            .filter(|(n, (k, _))| n.as_str() == key || k == key)
            .flat_map(|(_, (_, v))| v.iter().copied())
            .collect()
    };
    for r in &ctx.cfg.ratios {
        let (ha, hb) = (heights(&r.a), heights(&r.b));
        let (Some(ma), Some(mb)) = (
            median(ha.iter().map(|x| x.1).collect()),
            median(hb.iter().map(|x| x.1).collect()),
        ) else {
            continue;
        };
        let ratio = ma / mb;
        if ratio < r.min || ratio > r.max {
            out.push(Finding {
                tick: ha.iter().map(|x| x.0).min().unwrap_or(0),
                reason: format!("{} is {ratio:.2}x the height of {} (allowed {}..{})", r.a, r.b, r.min, r.max),
                evidence: json!({"a": r.a, "b": r.b, "median_a": ma, "median_b": mb, "ratio": ratio, "min": r.min, "max": r.max}),
            });
        }
    }
    out
}

// ---------------------------------------------------------------- objective_target

fn objective_target(ctx: &Ctx) -> Vec<Finding> {
    let mut g = Grouped::default();
    for s in ctx.samples {
        if let Some(t) = &s.perception.ui.objective_target {
            let on_screen = s
                .perception
                .entities
                .iter()
                .any(|e| e.id == *t && e.screen.is_some());
            let flagged = s.layout.as_ref().is_some_and(|l| {
                l.items
                    .iter()
                    .any(|i| i.id == *t || i.entity.as_deref() == Some(t))
            });
            if !on_screen && !flagged {
                g.stretch(t.clone(), s.tick, || {
                    (
                        format!("objective points at {t} which is neither on screen nor flagged"),
                        json!({"target": t, "objective": s.perception.ui.objective}),
                    )
                });
            }
        }
        g.end_sample();
    }
    g.out
}

// ---------------------------------------------------------------- banner

fn banner(ctx: &Ctx) -> Vec<Finding> {
    let scenes = scenes(ctx);
    let place = |i: usize| {
        if i == 0 {
            "(start)"
        } else {
            scenes[i - 1].1.as_str()
        }
    };
    // (id, text) visible since the last sample -> (scene it appeared in, tick, appeared mid-scene)
    let mut live: BTreeMap<(String, String), (usize, u64, bool)> = BTreeMap::new();
    let mut reported = BTreeSet::new();
    let mut prev_scene = usize::MAX;
    let mut out = vec![];
    for s in ctx.samples {
        let Some(l) = &s.layout else { continue };
        let scene = scene_index(&scenes, s.tick);
        let first_of_scene = scene != prev_scene;
        prev_scene = scene;
        let visible: BTreeMap<(String, String), &LayoutItem> = l
            .items
            .iter()
            .filter(|i| matches!(i.kind, LayoutKind::Prompt | LayoutKind::Panel))
            .filter_map(|i| {
                i.text
                    .as_deref()
                    .filter(|t| !t.is_empty())
                    .map(|t| ((i.id.clone(), t.to_string()), i))
            })
            .collect();
        live.retain(|k, _| visible.contains_key(k));
        for (k, item) in &visible {
            match live.get(k).copied() {
                None => {
                    live.insert(k.clone(), (scene, s.tick, !first_of_scene));
                }
                Some((from, t0, true)) if scene > from && reported.insert(k.clone()) => out.push(Finding {
                    tick: s.tick,
                    reason: format!("banner '{}' from scene {} outlived it into scene {}", k.1, place(from), place(scene)),
                    evidence: json!({"item": item_json(item), "from_scene": place(from), "to_scene": place(scene), "appeared_tick": t0}),
                }),
                _ => {}
            }
        }
    }
    out
}

// ---------------------------------------------------------------- dead_walk, stuck

fn dist(a: &Rect, b: &Rect) -> f64 {
    let ((x0, y0), (x1, y1)) = (center(a), center(b));
    ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt()
}

fn dead_walk(ctx: &Ctx) -> Vec<Finding> {
    let mut out = vec![];
    let (mut walked, mut start, mut prev_tick) = (0.0, 0, 0);
    let mut prev: Option<Rect> = None;
    for s in ctx.samples {
        let Some(p) = ctx.player(s) else { continue };
        if ctx
            .beats_between(prev_tick, s.tick)
            .any(|b| b.std.is_some())
        {
            (walked, start) = (0.0, s.tick);
        } else if let Some(q) = &prev {
            walked += dist(q, &p.world);
        }
        (prev, prev_tick) = (Some(p.world), s.tick);
        if walked > ctx.cfg.dead_walk_px {
            out.push(Finding {
                tick: s.tick,
                reason: format!("{} walked {walked:.0} world units since tick {start} with no standard event", who(p)),
                evidence: json!({"player": p.id, "distance": walked, "since_tick": start, "world": p.world}),
            });
            (walked, start) = (0.0, s.tick);
        }
    }
    out
}

fn stuck(ctx: &Ctx) -> Vec<Finding> {
    let scenes = scenes(ctx);
    let rate = f64::from(ctx.doc.header.tick_rate);
    let px = ctx.cfg.stuck_bucket_px.max(1.0);
    let mut out = vec![];
    // (position bucket, scene, tick counting started)
    let mut cur: Option<((i64, i64), &str, u64)> = None;
    let mut prev_tick = 0;
    for s in ctx.samples {
        let event = ctx
            .beats_between(prev_tick, s.tick)
            .any(|b| b.std.is_some());
        prev_tick = s.tick;
        let (Some(p), None) = (ctx.player(s), &s.perception.ui.dialogue) else {
            cur = None;
            continue;
        };
        let (cx, cy) = center(&p.world);
        let bucket = ((cx / px).floor() as i64, (cy / px).floor() as i64);
        let place = scene_place(&scenes, s.tick);
        let since = match cur {
            Some((b, pl, t0)) if b == bucket && pl == place && !event => t0,
            _ => s.tick,
        };
        cur = Some((bucket, place, since));
        if (s.tick - since) as f64 / rate > ctx.cfg.stuck_s {
            out.push(Finding {
                tick: s.tick,
                reason: format!("{} has not left {bucket:?} in scene '{place}' since tick {since} with no standard event", who(p)),
                evidence: json!({"player": p.id, "bucket": [bucket.0, bucket.1], "scene": place, "since_tick": since, "world": p.world}),
            });
            cur = Some((bucket, place, s.tick));
        }
    }
    out
}

// ---------------------------------------------------------------- claims

#[derive(Debug, PartialEq)]
struct Claim {
    n: u32,
    /// The number as written.
    word: String,
    /// The (up to two) words after it, lowercased.
    next: Vec<String>,
}

fn number(w: &str) -> Option<u32> {
    const TO_TWENTY: [&str; 20] = [
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
        "twenty",
    ];
    const TENS: [&str; 7] = [
        "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    if let Ok(n) = w.parse() {
        return Some(n);
    }
    match w {
        "dozen" => Some(12),
        "hundred" => Some(100),
        _ => TO_TWENTY
            .iter()
            .position(|x| *x == w)
            .map(|i| i as u32 + 1)
            .or_else(|| {
                TENS.iter()
                    .position(|x| *x == w)
                    .map(|i| (i as u32 + 3) * 10)
            }),
    }
}

/// Number words or digits in `line`, each with the two words after it.
fn claims_in(line: &str) -> Vec<Claim> {
    let toks: Vec<String> = line
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(String::from)
        .collect();
    toks.iter()
        .enumerate()
        .filter_map(|(i, w)| {
            let next: Vec<String> = toks[i + 1..].iter().take(2).cloned().collect();
            number(w).filter(|_| !next.is_empty()).map(|n| Claim {
                n,
                word: w.clone(),
                next,
            })
        })
        .collect()
}

/// "people" -> "person", trailing "es" after s/x/ch/sh, else a trailing "s".
fn singular(w: &str) -> String {
    if w == "people" {
        return "person".into();
    }
    let es = ["ses", "xes", "ches", "shes"]
        .iter()
        .any(|e| w.ends_with(e));
    w.strip_suffix(if es { "es" } else { "s" })
        .unwrap_or(w)
        .to_string()
}

/// Does the entity count as a `noun` ("person" means any character: not a prop, not the lead)?
fn is_noun(e: &Entity, noun: &str) -> bool {
    if noun == "person" {
        return !matches!(e.kind.as_str(), "prop" | "lead" | "player");
    }
    e.kind.to_lowercase().contains(noun)
        || e.name
            .as_deref()
            .is_some_and(|n| n.to_lowercase().contains(noun))
}

fn claims(ctx: &Ctx) -> Vec<Finding> {
    let mut out = vec![];
    for b in &ctx.doc.beats {
        let Some(StandardEvent::DialogueLine { speaker, line, .. }) = &b.std else {
            continue;
        };
        let t = b.ev.tick;
        let Some(sample) = ctx
            .samples
            .iter()
            .find(|s| s.tick >= t)
            .or(ctx.samples.last())
        else {
            continue;
        };
        for c in claims_in(line) {
            // ponytail: only nouns that name something the run ever draws are judged, so
            // "forty days" is ignored; the cost is a miss when the claimed thing is never there.
            let known = |noun: &str| {
                ctx.samples
                    .iter()
                    .flat_map(|s| &s.perception.entities)
                    .any(|e| is_noun(e, noun))
            };
            let Some(w) = c.next.iter().find(|w| known(&singular(w))) else {
                continue;
            };
            let noun = singular(w);
            let seen: Vec<&str> = sample
                .perception
                .entities
                .iter()
                .filter(|e| e.screen.is_some() && is_noun(e, &noun))
                .map(|e| e.id.as_str())
                .collect();
            if seen.len() != c.n as usize {
                out.push(Finding {
                    tick: t,
                    reason: format!("line claims {} {w}; {} on screen", c.word, seen.len()),
                    evidence: json!({"speaker": speaker, "line": line, "claimed": c.n, "noun": noun, "sample_tick": sample.tick, "on_screen": seen}),
                });
            }
        }
    }
    out
}

// ---------------------------------------------------------------- coverage

fn norm(t: &str) -> String {
    t.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn strings(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(norm(s)),
        Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
        Value::Object(o) => o.values().for_each(|x| strings(x, out)),
        _ => {}
    }
}

/// Everything the player is told in words at this sample, normalized and joined.
fn spoken(p: &Perception) -> String {
    let ui = &p.ui;
    let mut v = vec![norm(&p.text)];
    v.extend(ui.objective.iter().chain(&ui.prompts).map(|t| norm(t)));
    if let Some(d) = &ui.dialogue {
        v.push(norm(&d.line));
        v.extend(d.speaker.iter().map(|t| norm(t)));
    }
    for c in &ui.choices {
        v.push(norm(&c.label));
        v.extend(c.detail.iter().map(|t| norm(t)));
    }
    if let Some(c) = &ui.card {
        strings(c, &mut v);
    }
    v.join("\n")
}

fn coverage(ctx: &Ctx) -> Vec<Finding> {
    let mut g = Grouped::default();
    for s in ctx.samples {
        let Some(l) = &s.layout else { continue };
        // An item may name its entity by id or by display name (e.g. a portrait of "hero" for the lead).
        let ids: BTreeSet<String> = s
            .perception
            .entities
            .iter()
            .flat_map(|e| {
                [
                    e.id.to_lowercase(),
                    e.name.as_deref().unwrap_or(&e.id).to_lowercase(),
                ]
            })
            .collect();
        let heard = spoken(&s.perception);
        for i in &l.items {
            let backed = i
                .entity
                .as_deref()
                .is_some_and(|e| ids.contains(&e.to_lowercase()));
            let ok = match i.kind {
                LayoutKind::Sprite => backed,
                LayoutKind::Scenery => i.feature.is_some(),
                _ => {
                    // ponytail: HUD-like ids are exempt by name; a game that names HUD items otherwise lists them in its text.
                    let hud = ["hud", "dialogue", "objective"]
                        .iter()
                        .any(|h| i.id.contains(h));
                    let said = i
                        .text
                        .as_deref()
                        .map(norm)
                        .is_some_and(|t| !t.is_empty() && heard.contains(&t));
                    backed || hud || said
                }
            };
            if !ok {
                g.add(i.id.clone(), s.tick, || {
                    (
                        format!(
                            "layout item {} ({:?}) is not in perception",
                            label(i),
                            i.kind
                        ),
                        json!({"item": item_json(i), "entity": i.entity}),
                    )
                });
            }
        }
    }
    for b in &ctx.doc.beats {
        let t = b.ev.tick;
        let hears = |s: &Sample, name: &str| {
            let name = name.to_lowercase();
            s.perception.sounds.iter().any(|so| {
                so.id.to_lowercase().contains(&name) || so.source.to_lowercase().contains(&name)
            })
        };
        if let Some(StandardEvent::MusicCue {
            track,
            action: CueAction::Start,
        }) = &b.std
        {
            let Some(s) = ctx.samples.iter().find(|s| s.tick >= t) else {
                continue;
            };
            let stopped = ctx.doc.beats.iter().any(|x| {
                x.ev.tick >= t && x.ev.tick <= s.tick && matches!(&x.std, Some(StandardEvent::MusicCue { track: k, action: CueAction::Stop }) if k == track)
            });
            if !stopped && !hears(s, track) {
                g.add(format!("sound:cue:{track}"), s.tick, || {
                    (
                        format!("sound: music cue '{track}' started but no sound plays it"),
                        json!({"track": track, "cue_tick": t, "sounds": s.perception.sounds}),
                    )
                });
            }
        }
        // Keyed on the standard kind; an unmapped game kind literally named "sfx" with data.name still counts (pre-standard adapters).
        let sfx = match &b.std {
            Some(StandardEvent::Sfx { name, .. }) => Some(name.as_str()),
            None if matches!(&b.ev.kind, EventKind::Game(k) if k == "sfx") => {
                b.ev.data["name"].as_str()
            }
            _ => None,
        };
        if let Some(name) = sfx {
            let Some(s) = ctx.samples.iter().find(|s| s.tick == t) else {
                continue;
            };
            if !hears(s, name) {
                g.add(format!("sound:sfx:{name}"), t, || {
                    (
                        format!("sound: sfx '{name}' is not audible when it fires"),
                        json!({"name": name, "sounds": s.perception.sounds}),
                    )
                });
            }
        }
    }
    let mut out = g.out;
    out.sort_by_key(|f| f.tick);
    out
}

// ---------------------------------------------------------------- hud_words, hud_panels

/// Every HUD string at this sample as (text, is_prompt): layout text items plus the ui fields.
fn hud_texts(s: &Sample) -> Vec<(&str, bool)> {
    let ui = &s.perception.ui;
    let mut v: Vec<(&str, bool)> = ui.objective.iter().map(|t| (t.as_str(), false)).collect();
    v.extend(ui.prompts.iter().map(|t| (t.as_str(), true)));
    v.extend(ui.choices.iter().map(|c| (c.label.as_str(), false)));
    if let Some(l) = &s.layout {
        v.extend(
            l.items
                .iter()
                .filter(|i| is_text(i))
                .filter_map(|i| Some((i.text.as_deref()?, i.kind == LayoutKind::Prompt))),
        );
    }
    v.retain(|(t, _)| !t.trim().is_empty());
    v
}

fn hud_words(ctx: &Ctx) -> Vec<Finding> {
    let mut g = Grouped::default();
    for s in ctx.samples {
        for (text, prompt) in hud_texts(s) {
            let lower = text.to_lowercase();
            let word = lower
                .split(|c: char| !c.is_alphanumeric())
                .find(|w| ctx.cfg.hud_words.iter().any(|x| x.to_lowercase() == *w));
            if let Some(w) = word {
                g.stretch(format!("word|{text}"), s.tick, || {
                    (
                        format!("HUD shows design-note word '{w}': \"{text}\""),
                        json!({"text": text, "word": w}),
                    )
                });
            }
            let keys = |t: &str| {
                ctx.cfg.key_names.iter().any(|k| k.to_lowercase() == t)
                    || (t.chars().count() == 1 && t.chars().all(char::is_alphanumeric))
            };
            let mut toks = lower
                .split(|c: char| c.is_whitespace() || "/+,:".contains(c))
                .filter(|t| !t.is_empty())
                .peekable();
            if prompt && toks.peek().is_some() && toks.all(keys) {
                g.stretch(format!("keys|{text}"), s.tick, || {
                    (
                        format!("prompt names only keys: \"{text}\""),
                        json!({"text": text}),
                    )
                });
            }
        }
        g.end_sample();
    }
    g.out
}

fn hud_panels(ctx: &Ctx) -> Vec<Finding> {
    let mut g = Grouped::default();
    for s in ctx.samples {
        if let Some(l) = &s.layout {
            let panels: Vec<&LayoutItem> = l
                .items
                .iter()
                .filter(|i| i.kind == LayoutKind::Panel)
                .collect();
            // A panel fully inside another is part of it (mutual containment: keep the first).
            let top: Vec<&LayoutItem> = panels
                .iter()
                .enumerate()
                .filter(|(n, p)| {
                    !panels.iter().enumerate().any(|(m, o)| {
                        m != *n && inside(&p.rect, &o.rect) && (!inside(&o.rect, &p.rect) || m < *n)
                    })
                })
                .map(|(_, p)| *p)
                .collect();
            if top.len() > ctx.cfg.max_hud_panels {
                let ids: Vec<&str> = top.iter().map(|p| p.id.as_str()).collect();
                g.stretch(ids.join("|"), s.tick, || {
                    (
                        format!(
                            "{} HUD panels at once (max {}): {}",
                            top.len(),
                            ctx.cfg.max_hud_panels,
                            ids.join(", ")
                        ),
                        json!({"panels": top.iter().map(|p| item_json(p)).collect::<Vec<_>>()}),
                    )
                });
            }
        }
        g.end_sample();
    }
    g.out
}

// ---------------------------------------------------------------- provenance

fn provenance(ctx: &Ctx) -> Vec<Finding> {
    let mut g = Grouped::default();
    for s in ctx.samples {
        if let Some(l) = &s.layout {
            for e in &s.perception.entities {
                // Only a screen box claimed to be read from the game can be "restated".
                let (true, Some(b)) = (
                    e.drawn && crate::provenance::entity_source(e, "screen") == Some(Source::Game),
                    e.screen,
                ) else {
                    continue;
                };
                let off = match sprite(l, &e.id) {
                    None => Some(format!(
                        "{}'s game-sourced position ({:.0},{:.0}) has no drawn sprite: restated rather than read?",
                        who(e),
                        b.x,
                        b.y
                    )),
                    Some(i) => {
                        let (r, px) = (i.rect, ctx.cfg.provenance_px);
                        ((b.x - r.x).abs() > px || (b.y - r.y).abs() > px || (b.w - r.w).abs() > px || (b.h - r.h).abs() > px).then(|| {
                            format!("{}'s game-sourced position ({:.0},{:.0}) doesn't match its drawn sprite ({:.0},{:.0}): restated rather than read?", who(e), b.x, b.y, r.x, r.y)
                        })
                    }
                };
                if let Some(reason) = off {
                    g.stretch(e.id.clone(), s.tick, || (reason, json!({"entity": e.id, "screen": b, "sprite": sprite(l, &e.id).map(|i| i.rect)})));
                }
            }
        }
        g.end_sample();
    }
    g.out
}

/// Game-sourced lines found in nothing drawn: a line is drawn when it equals, contains or is
/// contained in a layout text item, a ui field or the dialogue (whitespace and case ignored).
fn provenance_share(ctx: &Ctx) -> Vec<Finding> {
    let mut g = Grouped::default();
    for s in ctx.samples {
        let (Some(l), Some(lines)) = (&s.layout, &s.perception.lines) else {
            g.end_sample();
            continue;
        };
        let ui = &s.perception.ui;
        let mut drawn: Vec<String> = l
            .items
            .iter()
            .filter(|i| is_text(i))
            .filter_map(|i| i.text.as_deref().map(norm))
            .collect();
        drawn.extend(ui.objective.iter().chain(&ui.prompts).map(|t| norm(t)));
        drawn.extend(ui.dialogue.iter().map(|d| norm(&d.line)));
        drawn.extend(ui.choices.iter().map(|c| norm(&c.label)));
        drawn.retain(|t| !t.is_empty());
        for line in lines.iter().filter(|l| l.source == Some(Source::Game)) {
            let t = norm(&line.text);
            if !t.is_empty()
                && !drawn
                    .iter()
                    .any(|d| d.contains(&t) || t.contains(d.as_str()))
            {
                g.stretch(t.clone(), s.tick, || {
                    (
                        format!(
                            "game-sourced line not found in anything drawn: \"{}\"",
                            line.text
                        ),
                        json!({"line": line.text}),
                    )
                });
            }
        }
        g.end_sample();
    }
    g.out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast_math() {
        let r = contrast_ratio(&[1.0, 1.0, 1.0], &[0.0, 0.0, 0.0, 0.5]).unwrap();
        assert!((r - 21.0).abs() < 1e-9, "{r}");
        assert!((contrast_ratio(&[0.5, 0.5, 0.5], &[0.5, 0.5, 0.5]).unwrap() - 1.0).abs() < 1e-9);
        assert_eq!(contrast_ratio(&[1.0], &[0.0, 0.0, 0.0]), None);
    }

    #[test]
    fn claims_parse() {
        let c = claims_in("There are forty angry people, and 3 goons; a dozen eggs.");
        assert_eq!(
            c[0],
            Claim {
                n: 40,
                word: "forty".into(),
                next: vec!["angry".into(), "people".into()]
            }
        );
        assert_eq!((c[1].n, c[1].next[0].as_str()), (3, "goons"));
        assert_eq!(c[2].n, 12);
        assert!(claims_in("no numbers here").is_empty());
        assert_eq!(number("twenty"), Some(20));
        assert_eq!(number("ninety"), Some(90));
        assert_eq!(
            (
                singular("people"),
                singular("goons"),
                singular("boxes"),
                singular("guards")
            ),
            ("person".into(), "goon".into(), "box".into(), "guard".into())
        );
    }

    #[test]
    fn geometry_and_stretches() {
        let r = |x, y, w, h| Rect { x, y, w, h };
        assert_eq!(
            overlap_area(&r(0.0, 0.0, 10.0, 10.0), &r(5.0, 5.0, 10.0, 10.0)),
            25.0
        );
        assert_eq!(
            overlap_area(&r(0.0, 0.0, 10.0, 10.0), &r(10.0, 0.0, 5.0, 5.0)),
            0.0
        );
        assert!(inside(&r(1.0, 1.0, 2.0, 2.0), &r(0.0, 0.0, 10.0, 10.0)));
        assert_eq!(median(vec![3.0, 1.0, 2.0]), Some(2.0));
        let mut g = Grouped::default();
        for (tick, hit) in [(0, true), (10, true), (20, false), (30, true)] {
            if hit {
                g.stretch("k".into(), tick, || ("r".into(), json!({})));
            }
            g.end_sample();
        }
        assert_eq!(g.out.len(), 2);
        assert_eq!(g.out[0].evidence["samples"], 2);
        assert_eq!(g.out[1].tick, 30);
    }
}
