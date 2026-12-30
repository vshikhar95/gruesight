//! Projections: one run, read as a document for one purpose (Markdown on stdout).

use crate::config::Game;
use crate::protocol::*;
use crate::provenance::{FOOTNOTE, authored_name, event_authored};
use crate::run::{Run, Sample, read_jsonl};
use anyhow::{Result, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Projection {
    /// Scene headings, who's present, action lines, dialogue, choices.
    Screenplay,
    /// Challenges, attempts, fails, retries, time between decisions.
    Gameplay,
    /// Every event, per tick, compact.
    Timeline,
    /// One frame per scene (short) or per beat (full), as a Markdown page next to the frames.
    Storyboard,
    /// Who is on screen when, drawn heights, entrances and exits, text overlaps (needs `layout`).
    Staging,
    /// Agent telemetry (prompts, model requests, tool calls) merged with the game spans each act produced
    /// (needs wall.jsonl; agent.jsonl from `agent-ingest` adds the agent side).
    AgentTimeline,
    /// (not built) which cue plays against which beat.
    MusicCues,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Detail {
    Short,
    Full,
}

pub struct Opts {
    pub from: u64,
    pub to: Option<u64>,
    pub detail: Detail,
}

/// A trace event with its standard reading, if its kind is mapped.
pub struct Beat {
    pub ev: TraceEvent,
    pub std: Option<StandardEvent>,
}

impl Beat {
    /// Fixed order within a tick (the adapter's order is not significant): what closes the
    /// outgoing scene, then the heading and its objective/music, then the player's input, then
    /// what the input sets off.
    fn rank(&self) -> u8 {
        use StandardEvent as S;
        match (&self.ev.kind, &self.std) {
            (EventKind::Core(CoreKind::Act), _) => 9,
            (EventKind::Core(CoreKind::Goal), _) => 19,
            (EventKind::Core(_), _) => 20,
            (_, Some(S::Choice { .. })) => 0,
            (_, Some(S::Fail { .. })) => 1,
            (_, Some(S::Retry { .. })) => 2,
            (_, Some(S::Success { .. })) => 3,
            (_, Some(S::ActorExit { .. }))
            | (
                _,
                Some(S::MusicCue {
                    action: CueAction::Stop,
                    ..
                }),
            ) => 4,
            (_, Some(S::Scene { .. })) => 5,
            (_, Some(S::ActorEnter { .. })) => 10,
            (_, Some(S::Objective { .. })) => 7,
            (_, Some(S::MusicCue { .. })) | (_, Some(S::Sfx { .. })) => 8,
            (_, Some(S::Attempt { .. })) => 11,
            (_, Some(S::DialogueLine { .. })) => 12,
            _ => 13,
        }
    }

    /// Sort position: an act recorded at tick T holds its buttons from T+1.
    fn at(&self) -> u64 {
        self.ev.tick + u64::from(self.ev.kind == EventKind::Core(CoreKind::Act))
    }

    /// An experimental flight event (`takeoff`, `apex`, `land`).
    pub fn is_experience(&self) -> bool {
        matches!(&self.ev.kind, EventKind::Game(k) if crate::facts::is_experience_kind(k))
    }

    pub fn act(&self) -> Option<(Vec<String>, u64)> {
        (self.ev.kind == EventKind::Core(CoreKind::Act)).then(|| {
            let d = &self.ev.data;
            let buttons = d["buttons"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|b| b.as_str().map(String::from))
                .collect();
            (buttons, d["frames"].as_u64().unwrap_or(0))
        })
    }
}

pub struct Doc {
    pub header: Header,
    pub id: String,
    /// Every trace event in reading order (by tick, then a fixed rank).
    pub beats: Vec<Beat>,
    /// Last tick of the run (end of the last act).
    pub end: u64,
}

impl Doc {
    pub fn load(dir: &Path) -> Result<Doc> {
        Self::from_trace(dir, read_jsonl(&dir.join("trace.jsonl"))?)
    }

    pub fn from_trace(dir: &Path, trace: Vec<TraceRecord>) -> Result<Doc> {
        let mut it = trace.into_iter();
        let Some(TraceRecord::Header(header)) = it.next() else {
            bail!("{}: no trace header", dir.display())
        };
        let mapping: BTreeMap<&str, StandardKind> = header
            .event_kinds
            .iter()
            .filter_map(|k| k.standard.map(|s| (k.kind.as_str(), s)))
            .collect();
        let mut beats: Vec<Beat> = vec![];
        for r in it {
            let TraceRecord::Event(ev) = r else {
                bail!("{}: second header", dir.display())
            };
            let std = match &ev.kind {
                EventKind::Game(k) => mapping
                    .get(k.as_str())
                    .and_then(|s| StandardEvent::parse(*s, &ev.data).ok()),
                EventKind::Core(_) => None,
            };
            beats.push(Beat { ev, std });
        }
        beats.sort_by_cached_key(|b| (b.at(), b.rank(), b.ev.data.to_string()));
        let end = beats
            .iter()
            .map(|b| b.ev.tick + b.act().map_or(0, |a| a.1))
            .max()
            .unwrap_or(0);
        let id = dir
            .file_name()
            .map_or("run".into(), |n| n.to_string_lossy().into_owned());
        Ok(Doc {
            header,
            id,
            beats,
            end,
        })
    }

    pub fn clock(&self, tick: u64) -> String {
        let s = tick as f64 / f64::from(self.header.tick_rate);
        format!("{}:{:04.1}", (s / 60.0) as u64, s % 60.0)
    }

    fn secs(&self, ticks: u64) -> String {
        format!("{:.1} s", ticks as f64 / f64::from(self.header.tick_rate))
    }

    fn title(&self, what: &str, opts: &Opts, extra: &str) -> String {
        let h = &self.header;
        let to = opts.to.unwrap_or(self.end).min(self.end);
        format!(
            "# {what}: {}\n\n_Run `{}` · seed {} · start `{}`{extra} · {} · recorded {}._  \n_Ticks {}–{to} ({}–{})._\n\n",
            h.game,
            self.id,
            h.seed,
            h.start,
            serde_json::to_value(h.mode)
                .unwrap()
                .as_str()
                .unwrap_or("?"),
            h.created,
            opts.from,
            self.clock(opts.from),
            self.clock(to)
        )
    }

    /// The beats in range. The experimental flight kinds are left out: they feed EXPERIENCE, a jump is not progress.
    fn in_range<'a>(&'a self, opts: &'a Opts) -> impl Iterator<Item = &'a Beat> + 'a {
        self.beats.iter().filter(move |b| {
            b.ev.tick >= opts.from && opts.to.is_none_or(|t| b.ev.tick <= t) && !b.is_experience()
        })
    }
}

pub fn project(dir: &Path, game: Option<&Path>, which: Projection, opts: &Opts) -> Result<String> {
    match which {
        Projection::Screenplay => screenplay(dir, game, opts),
        Projection::Gameplay => Ok(gameplay(&Doc::load(dir)?, opts)),
        Projection::Timeline => Ok(timeline(&Doc::load(dir)?, opts)),
        Projection::Storyboard => storyboard(dir, game, opts),
        Projection::Staging => staging(dir, game, opts),
        Projection::AgentTimeline => crate::agent::timeline(dir),
        Projection::MusicCues => bail!(
            "projection music-cues is not built yet: it needs music score files (per-note beat/time/instrument from the track scripts) alongside music_cue events"
        ),
    }
}

// ---------------------------------------------------------------- screenplay

fn screenplay(dir: &Path, game: Option<&Path>, opts: &Opts) -> Result<String> {
    let doc = Doc::load(dir)?;
    let scenes: Vec<&Beat> = doc
        .in_range(opts)
        .filter(|b| matches!(b.std, Some(StandardEvent::Scene { .. })))
        .collect();
    // Replay to see who is present at the opening and at each scene heading.
    let mut ticks: Vec<u64> = scenes.iter().map(|b| b.ev.tick).collect();
    ticks.push(opts.from.min(doc.end));
    ticks.sort();
    ticks.dedup();
    let game = Game::for_run(dir, game)?;
    let (run, replayed) = Run::replay(dir, &game, &ticks)?;
    let continuous = &run.hello.continuous_starts;
    let start_kind = match () {
        _ if continuous.is_empty() => "",
        _ if continuous.contains(&doc.header.start) => " (continuous)",
        _ => " (jump-in, mid-story)",
    };
    run.abandon();
    let present: BTreeMap<u64, Vec<String>> = replayed
        .observed
        .into_iter()
        .map(|smp| {
            let (t, p) = (smp.tick, smp.perception);
            let mut names: Vec<String> = vec![];
            for e in p.entities.iter().filter(|e| {
                e.drawn && e.screen.is_some() && !matches!(e.kind.as_str(), "prop" | "scenery")
            }) {
                let n = e.name.clone().unwrap_or_else(|| e.id.clone());
                if !names.contains(&n) {
                    names.push(n);
                }
            }
            (t, names)
        })
        .collect();

    let full = opts.detail == Detail::Full;
    let mut out = doc.title("Screenplay", opts, start_kind);
    let heading =
        |out: &mut String, n: usize, place: &str, time: Option<&str>, tick: u64, dag: bool| {
            let time = time
                .map(|t| format!(" — {}", t.to_uppercase()))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "## {n}. {}{time}{}\n",
                place.to_uppercase(),
                if dag { " †" } else { "" }
            );
            let who = present
                .get(&tick)
                .filter(|w| !w.is_empty())
                .map(|w| format!(" · Present: {}.", w.join(", ")))
                .unwrap_or_default();
            let _ = writeln!(out, "`{}`{who}\n", doc.clock(tick));
        };
    // Opening heading unless the range opens on a scene: the scene in force at `from`, or the run's start.
    // (A scene at tick 0, from `reset`, is the opening: no synthetic start heading, whatever sorts first.)
    let opens_with_scene = opts.from == 0
        && doc
            .in_range(opts)
            .any(|b| b.ev.tick == 0 && matches!(b.std, Some(StandardEvent::Scene { .. })));
    if !opens_with_scene
        && doc
            .in_range(opts)
            .next()
            .is_some_and(|b| !matches!(b.std, Some(StandardEvent::Scene { .. })))
    {
        let current =
            doc.beats.iter().rev().find(|b| {
                b.ev.tick < opts.from && matches!(b.std, Some(StandardEvent::Scene { .. }))
            });
        match current.and_then(|b| b.std.as_ref()) {
            Some(StandardEvent::Scene { place, time }) => {
                let dag = current.is_some_and(|b| event_authored(&b.ev.sources));
                heading(
                    &mut out,
                    0,
                    &format!("{place} (continued)"),
                    time.as_deref(),
                    opts.from,
                    dag,
                )
            }
            _ => heading(
                &mut out,
                0,
                &format!("start: {}", doc.header.start),
                None,
                opts.from,
                false,
            ),
        }
    }

    let mut scene_no = 0;
    let mut actions: Vec<(Vec<String>, u64, u64)> = vec![]; // pending (buttons, frames, tick), short mode
    let mut challenge: Option<String> = None;
    // Short mode: drop sub-half-second waits and fold repeats ("taps CONFIRM ×5").
    let flush = |out: &mut String, actions: &mut Vec<(Vec<String>, u64, u64)>| {
        let half = u64::from(doc.header.tick_rate) / 2;
        let mut parts: Vec<(String, u32)> = vec![];
        for (b, f, _) in actions
            .iter()
            .filter(|(b, f, _)| !b.is_empty() || *f >= half)
        {
            let p = action_phrase(&doc, b, *f);
            match parts.last_mut() {
                Some((last, n)) if *last == p => *n += 1,
                _ => parts.push((p, 1)),
            }
        }
        let parts: Vec<String> = parts
            .into_iter()
            .map(|(p, n)| if n > 1 { format!("{p} ×{n}") } else { p })
            .collect();
        if !parts.is_empty() {
            let _ = writeln!(out, "The player {}.\n", join_and(&parts));
        }
        actions.clear();
    };
    let taps_only = |actions: &[(Vec<String>, u64, u64)]| {
        actions.iter().all(|(b, f, _)| b.is_empty() || *f <= TAP)
    };
    let mut objective: Option<String> = None;
    for b in doc.in_range(opts) {
        let at = if full {
            format!("`{}` ", doc.clock(b.ev.tick))
        } else {
            String::new()
        };
        if let Some((buttons, frames)) = b.act() {
            if full {
                let _ = writeln!(
                    out,
                    "{at}The player {}.\n",
                    action_phrase(&doc, &buttons, frames)
                );
            } else {
                match actions.last_mut() {
                    Some(last) if last.0 == buttons => last.1 += frames,
                    _ => actions.push((buttons, frames, b.ev.tick)),
                }
            }
            continue;
        }
        let line = match &b.std {
            Some(StandardEvent::Scene { place, time }) => {
                flush(&mut out, &mut actions);
                scene_no += 1;
                heading(
                    &mut out,
                    scene_no,
                    place,
                    time.as_deref(),
                    b.ev.tick,
                    event_authored(&b.ev.sources),
                );
                continue;
            }
            Some(StandardEvent::ActorEnter { actor, from }) => {
                format!(
                    "**{}** enters{}.",
                    actor.to_uppercase(),
                    from.as_ref()
                        .map(|f| format!(
                            " from {}",
                            if f.starts_with("the ") {
                                f.clone()
                            } else {
                                format!("the {f}")
                            }
                        ))
                        .unwrap_or_default()
                )
            }
            Some(StandardEvent::ActorExit { actor, to }) => {
                format!(
                    "**{}** exits{}.",
                    actor.to_uppercase(),
                    to.as_ref().map(|t| format!(" to {t}")).unwrap_or_default()
                )
            }
            Some(StandardEvent::DialogueLine {
                speaker,
                line,
                page,
                pages,
            }) => {
                if !full && taps_only(&actions) {
                    actions.clear(); // advancing the dialogue box: the line itself is the beat
                }
                let who = speaker
                    .as_deref()
                    .map_or("(VOICE)".to_string(), str::to_uppercase);
                let pg = match (page, pages) {
                    (Some(p), Some(n)) => format!(" (page {p}/{n})"),
                    (Some(p), None) => format!(" (page {p})"),
                    _ => String::new(),
                };
                format!("**{who}**{pg}  \n> {line}")
            }
            Some(StandardEvent::Choice {
                options,
                picked,
                consequence,
            }) => {
                let opts: Vec<String> = if options.is_empty() {
                    vec![format!("**{picked}**")]
                } else {
                    options
                        .iter()
                        .map(|o| {
                            if o == picked {
                                format!("**{o}**")
                            } else {
                                o.clone()
                            }
                        })
                        .collect()
                };
                let then = consequence
                    .as_ref()
                    .map(|c| format!(" → {c}"))
                    .unwrap_or_default();
                format!("CHOICE: {}{then}", opts.join(" / "))
            }
            Some(StandardEvent::Objective { text }) => {
                if objective.as_ref() == Some(text) {
                    continue; // re-shown, not changed
                }
                objective = Some(text.clone());
                format!("_Objective: {text}_")
            }
            Some(StandardEvent::MusicCue { track, action }) => {
                format!(
                    "♪ _{track} {}._",
                    if *action == CueAction::Start {
                        "starts"
                    } else {
                        "stops"
                    }
                )
            }
            Some(StandardEvent::Sfx { .. }) if !full => continue,
            Some(StandardEvent::Sfx { name, .. }) => format!("_(sfx {name})_"),
            Some(StandardEvent::Attempt { challenge: c }) => {
                challenge = Some(c.clone());
                format!("The player takes on **{c}**.")
            }
            Some(StandardEvent::Fail {
                challenge: c,
                reason,
            }) => {
                if c.is_some() {
                    challenge = c.clone();
                }
                let c = c
                    .clone()
                    .or_else(|| challenge.clone())
                    .map(|c| format!(" at **{c}**"))
                    .unwrap_or_default();
                format!(
                    "The player fails{c}{}.",
                    reason
                        .as_ref()
                        .map(|r| format!(": {r}"))
                        .unwrap_or_default()
                )
            }
            Some(StandardEvent::Retry { reason, .. }) => {
                format!(
                    "RETRY{}.",
                    reason
                        .as_ref()
                        .map(|r| format!(": {r}"))
                        .unwrap_or_default()
                )
            }
            Some(StandardEvent::Success { challenge: c }) => format!("The player clears **{c}**."),
            None if full => format!("_({} {})_", kind_name(&b.ev.kind), b.ev.data),
            None => continue,
        };
        flush(&mut out, &mut actions);
        let _ = writeln!(out, "{at}{line}{}\n", dag(b));
    }
    flush(&mut out, &mut actions);
    if scene_no == 0 && doc.beats.iter().all(|b| b.std.is_none()) {
        out += "_No standard events in this run: map game kinds with `event_kinds[].standard` (PROTOCOL.md) for scenes, entrances, dialogue and choices._\n";
    }
    Ok(with_footnote(out))
}

/// " †" for a line built from an event with an authored data field.
fn dag(b: &Beat) -> &'static str {
    if event_authored(&b.ev.sources) {
        " †"
    } else {
        ""
    }
}

/// Add the provenance footnote when any line was marked.
fn with_footnote(mut out: String) -> String {
    if out.contains('†') {
        let _ = write!(out, "\n{FOOTNOTE}\n");
    }
    out
}

/// Holds this short (≤ 0.1 s at 60 Hz) read as a tap.
const TAP: u64 = 6;

fn action_phrase(doc: &Doc, buttons: &[String], frames: u64) -> String {
    let keys = buttons
        .iter()
        .map(|b| b.to_uppercase())
        .collect::<Vec<_>>()
        .join("+");
    match (buttons.is_empty(), frames) {
        (true, _) => format!("waits {}", doc.secs(frames)),
        (false, f) if f <= TAP => format!("taps {keys}"),
        (false, _) => format!("holds {keys} for {}", doc.secs(frames)),
    }
}

fn join_and(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{}, then {last}", init.join(", ")),
    }
}

fn kind_name(k: &EventKind) -> String {
    match k {
        EventKind::Core(c) => c.name().to_string(),
        EventKind::Game(g) => g.clone(),
    }
}

// ---------------------------------------------------------------- gameplay

/// How a challenge bracket ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BracketEnd {
    /// Still open at the end of the run.
    Open,
    /// Closed by a `success` at this tick.
    Cleared(u64),
    /// Closed by a `fail` at this tick.
    Failed(u64),
    /// Replaced by a new `attempt` (or, for an inferred bracket, closed by another challenge's `fail`) at this tick.
    Superseded(u64),
}

/// One stretch of play for a challenge: from its `attempt` to its `success`/`fail`, or an inferred
/// one that opens at a `fail` with no attempt seen and runs to its `success` or the end of the run.
#[derive(Debug, Clone)]
pub struct Bracket {
    pub name: String,
    pub start: u64,
    pub inferred: bool,
    /// Autoplay decisions made inside it.
    pub decisions: u32,
    pub end: BracketEnd,
    /// Counted in "Decisions per challenge" (a real bracket replaced by a new attempt, or still
    /// open at the end, is not).
    banked: bool,
}

impl Bracket {
    /// Whether `tick` is inside: from the opening event's tick up to, not including, the closing event's.
    fn contains(&self, tick: u64) -> bool {
        tick >= self.start
            && match self.end {
                BracketEnd::Open => true,
                BracketEnd::Cleared(t) | BracketEnd::Failed(t) | BracketEnd::Superseded(t) => {
                    tick < t
                }
            }
    }
}

/// The attempt -> success/fail bracket state machine shared by the gameplay projection and
/// `export-imitation`. Feed it beats in reading order, then `finish`.
#[derive(Default)]
pub struct Brackets {
    /// Every bracket, in the order they opened.
    pub list: Vec<Bracket>,
    /// Autoplay decisions seen, and those outside any bracket.
    pub total: u32,
    pub outside: u32,
    open: Option<usize>,
    current: Option<String>,
    place: Option<String>,
    attempted: BTreeSet<String>,
}

impl Brackets {
    /// Take one beat. For an `attempt`, `fail`, `retry` or `success`, returns the challenge it
    /// belongs to (an unnamed fail/retry belongs to the latest named challenge, else the current
    /// scene) and whether it opened an inferred bracket.
    pub fn feed(&mut self, b: &Beat) -> Option<(String, bool)> {
        let t = b.ev.tick;
        if b.ev.kind == EventKind::Core(CoreKind::Decision) {
            self.total += 1;
            match self.open {
                Some(i) => self.list[i].decisions += 1,
                None => self.outside += 1,
            }
            return None;
        }
        let named = |c: &Option<String>| {
            c.clone()
                .or_else(|| self.current.clone())
                .or_else(|| self.place.clone())
                .unwrap_or_else(|| "(unnamed)".into())
        };
        let name = match &b.std {
            Some(StandardEvent::Attempt { challenge } | StandardEvent::Success { challenge }) => {
                challenge.clone()
            }
            Some(
                StandardEvent::Fail { challenge, .. } | StandardEvent::Retry { challenge, .. },
            ) => named(challenge),
            Some(StandardEvent::Scene { place, .. }) => {
                self.place = Some(place.clone());
                self.current = None;
                return None;
            }
            _ => return None,
        };
        if matches!(
            &b.std,
            Some(StandardEvent::Attempt { .. } | StandardEvent::Success { .. })
        ) || matches!(
            &b.std,
            Some(
                StandardEvent::Fail {
                    challenge: Some(_),
                    ..
                } | StandardEvent::Retry {
                    challenge: Some(_),
                    ..
                }
            )
        ) {
            self.current = Some(name.clone());
        }
        // Only a challenge never attempted gets an inferred bracket; later fails after a real attempt don't.
        let can_infer = !self.attempted.contains(&name);
        let mut inferred_here = false;
        match &b.std {
            Some(StandardEvent::Attempt { .. }) => {
                self.close(BracketEnd::Superseded(t));
                self.open_new(&name, t, false);
                self.attempted.insert(name.clone());
            }
            Some(StandardEvent::Success { .. }) => self.close(BracketEnd::Cleared(t)),
            Some(StandardEvent::Fail { .. }) => match self.open {
                Some(i) if self.list[i].inferred && self.list[i].name == name => {} // stays open
                Some(i) => {
                    let was_inferred = self.list[i].inferred;
                    self.close(if was_inferred {
                        BracketEnd::Superseded(t)
                    } else {
                        BracketEnd::Failed(t)
                    });
                    if was_inferred && can_infer {
                        inferred_here = true;
                        self.open_new(&name, t, true);
                    }
                }
                None if can_infer => {
                    inferred_here = true;
                    self.open_new(&name, t, true);
                }
                None => {}
            },
            _ => {}
        }
        Some((name, inferred_here))
    }

    /// End of input: an open inferred bracket still counts; an open real one does not.
    pub fn finish(&mut self) {
        if let Some(i) = self.open.take() {
            self.list[i].banked |= self.list[i].inferred;
        }
    }

    fn open_new(&mut self, name: &str, start: u64, inferred: bool) {
        self.list.push(Bracket {
            name: name.to_string(),
            start,
            inferred,
            decisions: 0,
            end: BracketEnd::Open,
            banked: false,
        });
        self.open = Some(self.list.len() - 1);
    }

    /// Close the open bracket with `end`. Counted (banked) when it ended by `success`/`fail`, or is inferred.
    fn close(&mut self, end: BracketEnd) {
        if let Some(i) = self.open.take() {
            let b = &mut self.list[i];
            b.banked = !matches!(end, BracketEnd::Superseded(_)) || b.inferred;
            b.end = end;
        }
    }

    /// The bracket play at `tick` (a decision's or an act's start tick) falls in, and how many
    /// later brackets the same challenge had.
    pub fn at(&self, tick: u64) -> Option<(&Bracket, u32)> {
        let i = self.list.iter().rposition(|b| b.start <= tick)?;
        let b = &self.list[i];
        b.contains(tick).then(|| {
            (
                b,
                self.list[i + 1..]
                    .iter()
                    .filter(|l| l.name == b.name)
                    .count() as u32,
            )
        })
    }
}

/// Every challenge bracket of a run.
pub fn challenge_brackets(doc: &Doc) -> Brackets {
    let mut br = Brackets::default();
    for b in &doc.beats {
        br.feed(b);
    }
    br.finish();
    br
}

#[derive(Default)]
struct Challenge {
    first: Option<u64>,
    attempts: u32,
    fails: u32,
    retries: u32,
    cleared: Option<u64>,
}

fn gameplay(doc: &Doc, opts: &Opts) -> String {
    let mut out = doc.title("Gameplay", opts, "");
    let mut log = String::new();
    let mut challenges: BTreeMap<String, Challenge> = BTreeMap::new();
    let mut order: Vec<String> = vec![];
    let mut objective: Option<String> = None;
    let mut decisions: Vec<(u64, Vec<String>)> = vec![]; // input changes
    // Autoplay: decisions inside attempt -> success/fail brackets, per challenge, and outside any.
    let mut brackets = Brackets::default();
    let mut goal: Option<String> = None;
    for b in doc.in_range(opts) {
        let t = b.ev.tick;
        let fed = brackets.feed(b);
        match b.ev.kind {
            EventKind::Core(CoreKind::Decision) => continue,
            EventKind::Core(CoreKind::Goal) => {
                let text = b.ev.data["text"].as_str().unwrap_or("");
                if goal.as_deref() != Some(text) {
                    let trigger = b.ev.data["trigger"].as_str().unwrap_or("?");
                    let _ = writeln!(log, "- `{}` goal ({trigger}): {text}", doc.clock(t));
                    goal = Some(text.to_string());
                }
                continue;
            }
            _ => {}
        }
        if let Some((buttons, _)) = b.act() {
            if decisions.last().is_none_or(|d| d.1 != buttons) {
                decisions.push((t, buttons));
            }
            continue;
        }
        let what = match &b.std {
            Some(StandardEvent::Attempt { .. }) => "attempt".to_string(),
            Some(StandardEvent::Fail { reason, .. }) => format!(
                "FAIL{}",
                reason
                    .as_ref()
                    .map(|r| format!(" — {r}"))
                    .unwrap_or_default()
            ),
            Some(StandardEvent::Retry { reason, .. }) => format!(
                "retry{}",
                reason
                    .as_ref()
                    .map(|r| format!(" — {r}"))
                    .unwrap_or_default()
            ),
            Some(StandardEvent::Success { .. }) => "CLEARED".to_string(),
            Some(StandardEvent::Scene { place: p, .. }) => {
                let _ = writeln!(log, "- `{}` scene: {p}", doc.clock(t));
                continue;
            }
            Some(StandardEvent::Objective { text }) => {
                if objective.as_ref() == Some(text) {
                    continue;
                }
                objective = Some(text.clone());
                let _ = writeln!(log, "- `{}` objective: {text}", doc.clock(t));
                continue;
            }
            _ => continue,
        };
        let (name, inferred_here) =
            fed.expect("attempt, fail, retry and success always name a challenge");
        let note = if inferred_here {
            " (inferred: no attempt seen)"
        } else {
            ""
        };
        if !order.contains(&name) {
            order.push(name.clone());
        }
        let c = challenges.entry(name.clone()).or_default();
        match &b.std {
            Some(StandardEvent::Attempt { .. }) => {
                c.attempts += 1;
                c.first.get_or_insert(t);
            }
            Some(StandardEvent::Fail { .. }) => c.fails += 1,
            Some(StandardEvent::Retry { .. }) => c.retries += 1,
            _ => {
                c.cleared.get_or_insert(t);
            }
        }
        let _ = writeln!(log, "- `{}` **{name}**: {what}{note}", doc.clock(t));
    }

    brackets.finish();
    let mut inferred: BTreeSet<String> = BTreeSet::new();
    let mut bracketed: BTreeMap<String, (u32, u32)> = BTreeMap::new(); // challenge -> (brackets, decisions)
    for br in brackets.list.iter().filter(|b| b.banked) {
        if br.inferred {
            inferred.insert(br.name.clone());
        }
        let e = bracketed.entry(br.name.clone()).or_default();
        *e = (e.0 + 1, e.1 + br.decisions);
    }
    let (auto_total, auto_outside) = (brackets.total, brackets.outside);

    // Summary
    let to = opts.to.unwrap_or(doc.end).min(doc.end);
    let played = to.saturating_sub(opts.from);
    let mut gaps: Vec<(u64, u64)> = decisions
        .windows(2)
        .map(|w| (w[1].0 - w[0].0, w[0].0))
        .collect();
    if let Some(last) = decisions.last() {
        gaps.push((to.saturating_sub(last.0), last.0));
    }
    let _ = writeln!(out, "## Summary\n");
    let _ = writeln!(
        out,
        "- Played {} ({played} ticks) with {} input changes (decisions).",
        doc.secs(played),
        decisions.len()
    );
    if !gaps.is_empty() {
        let mean = gaps.iter().map(|g| g.0).sum::<u64>() / gaps.len() as u64;
        let longest = gaps.iter().max().expect("non-empty");
        let _ = writeln!(
            out,
            "- Time between decisions: mean {}, longest {} (from {}).",
            doc.secs(mean),
            doc.secs(longest.0),
            doc.clock(longest.1)
        );
    }
    let total = |f: fn(&Challenge) -> u32| challenges.values().map(f).sum::<u32>();
    let _ = writeln!(
        out,
        "- Challenges: {} seen, {} cleared; {} attempts, {} fails, {} retries.\n",
        challenges.len(),
        challenges.values().filter(|c| c.cleared.is_some()).count(),
        total(|c| c.attempts),
        total(|c| c.fails),
        total(|c| c.retries)
    );
    if !challenges.is_empty() {
        out += "## Challenges\n\n| challenge | attempts | fails | retries | cleared at | first attempt → cleared |\n|---|---|---|---|---|---|\n";
        for name in &order {
            let c = &challenges[name];
            let cleared = c.cleared.map_or("—".into(), |t| doc.clock(t));
            let took = match (c.first, c.cleared) {
                (Some(a), Some(b)) if b >= a => doc.secs(b - a),
                _ => "—".into(),
            };
            let tag = if inferred.contains(name) {
                " (inferred)"
            } else {
                ""
            };
            let _ = writeln!(
                out,
                "| {name}{tag} | {} | {} | {} | {cleared} | {took} |",
                c.attempts, c.fails, c.retries
            );
        }
        out += "\n";
    } else {
        out += "_No attempt/fail/retry/success events: map game kinds onto them (PROTOCOL.md, standard vocabulary)._\n\n";
    }
    if auto_total > 0 {
        out += "## Decisions per challenge\n\n";
        if !bracketed.is_empty() {
            out += "| challenge | attempt→success/fail brackets | decisions | per bracket |\n|---|---|---|---|\n";
            for (n, (b, d)) in &bracketed {
                let tag = if inferred.contains(n) {
                    " (inferred)"
                } else {
                    ""
                };
                let _ = writeln!(
                    out,
                    "| {n}{tag} | {b} | {d} | {:.1} |",
                    f64::from(*d) / f64::from(*b)
                );
            }
            out += "\n";
        }
        let _ = writeln!(
            out,
            "{auto_total} autoplay decisions, {auto_outside} outside any challenge.\n"
        );
    }
    if !log.is_empty() {
        let _ = writeln!(out, "## Log\n\n{log}");
    }
    gaps.sort_by(|a, b| b.cmp(a));
    let shown = if opts.detail == Detail::Full {
        gaps.len()
    } else {
        gaps.len().min(5)
    };
    if shown > 0 {
        let _ = writeln!(out, "## Longest gaps between decisions\n");
        for (len, from) in gaps.iter().take(shown) {
            let held = decisions
                .iter()
                .find(|d| d.0 == *from)
                .map(|d| d.1.join("+"))
                .filter(|s| !s.is_empty())
                .unwrap_or("nothing".into());
            let _ = writeln!(
                out,
                "- {} from {} holding {held}",
                doc.secs(*len),
                doc.clock(*from)
            );
        }
    }
    out
}

// ---------------------------------------------------------------- timeline

fn timeline(doc: &Doc, opts: &Opts) -> String {
    let mut out = doc.title("Timeline", opts, "");
    out += "```text\n";
    for b in doc.in_range(opts) {
        let span =
            b.ev.span
                .as_ref()
                .map(|s| format!("[{s}]"))
                .unwrap_or_default();
        let std = b
            .std
            .as_ref()
            .map(|s| {
                format!(
                    "={}",
                    serde_json::to_value(s).unwrap()["standard"]
                        .as_str()
                        .unwrap_or("?")
                )
            })
            .unwrap_or_default();
        let mut data = b.ev.data.to_string();
        if opts.detail == Detail::Short && data.chars().count() > 100 {
            data = data.chars().take(97).collect::<String>() + "...";
        }
        let _ = writeln!(
            out,
            "{:>8} {:>6} {}{std}{span} {data}",
            doc.clock(b.ev.tick),
            b.ev.tick,
            kind_name(&b.ev.kind)
        );
    }
    out += "```\n";
    out
}

// ---------------------------------------------------------------- scenes, shared by staging and storyboard

struct Span {
    n: usize,
    start: u64,
    end: u64,
    place: String,
    time: Option<String>,
    /// The scene event has an authored data field.
    authored: bool,
}

impl Span {
    fn title(&self) -> String {
        let time = self
            .time
            .as_ref()
            .map(|t| format!(" — {}", t.to_uppercase()))
            .unwrap_or_default();
        format!(
            "{}. {}{time}{}",
            self.n,
            self.place.to_uppercase(),
            if self.authored { " †" } else { "" }
        )
    }
}

/// Scenes in range, split like the screenplay: scene 0 (the opening) exists unless the range opens on a scene.
fn scenes(doc: &Doc, opts: &Opts) -> Vec<Span> {
    let to = opts.to.unwrap_or(doc.end).min(doc.end);
    let mut out: Vec<Span> = vec![];
    if doc
        .in_range(opts)
        .next()
        .is_none_or(|b| !matches!(b.std, Some(StandardEvent::Scene { .. })))
    {
        let current =
            doc.beats.iter().rev().find(|b| {
                b.ev.tick < opts.from && matches!(b.std, Some(StandardEvent::Scene { .. }))
            });
        let (place, time) = match current.and_then(|b| b.std.as_ref()) {
            Some(StandardEvent::Scene { place, time }) => {
                (format!("{place} (continued)"), time.clone())
            }
            _ => (format!("start: {}", doc.header.start), None),
        };
        let authored = current.is_some_and(|b| event_authored(&b.ev.sources));
        out.push(Span {
            n: 0,
            start: opts.from,
            end: to,
            place,
            time,
            authored,
        });
    }
    for b in doc.in_range(opts) {
        if let Some(StandardEvent::Scene { place, time }) = &b.std {
            out.push(Span {
                n: out.last().map_or(1, |s| s.n + 1),
                start: b.ev.tick,
                end: to,
                place: place.clone(),
                time: time.clone(),
                authored: event_authored(&b.ev.sources),
            });
        }
    }
    for i in 1..out.len() {
        out[i - 1].end = out[i].start;
    }
    out
}

fn person(e: &Entity) -> bool {
    e.drawn && e.screen.is_some() && !matches!(e.kind.as_str(), "prop" | "scenery")
}

fn who(e: &Entity) -> String {
    e.name.clone().unwrap_or_else(|| e.id.clone())
}

// ---------------------------------------------------------------- staging

fn overlap_area(a: &Rect, b: &Rect) -> f64 {
    let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
}

/// "the right edge" if the box touches a screen edge (within `edge` px), else "place (x,y)".
fn edge_or_place(r: &Rect, screen: &Rect, edge: f64) -> Result<&'static str, String> {
    match () {
        _ if r.x <= edge => Ok("left"),
        _ if r.x + r.w >= screen.w - edge => Ok("right"),
        _ => Err(format!("{:.0},{:.0}", r.x, r.y)),
    }
}

fn range_str(doc: &Doc, a: u64, b: u64) -> String {
    format!("`{}`–`{}`", doc.clock(a), doc.clock(b))
}

#[derive(Default)]
struct Cast {
    /// Display name (with the entity id when another cast member shares it).
    name: String,
    /// (first tick, last tick) stretches of consecutive samples on screen.
    stretches: Vec<(u64, u64)>,
    heights: Vec<f64>,
    /// The entity's name is authored.
    authored: bool,
    /// (tick, "facing/state" text) at each change.
    poses: Vec<(u64, String)>,
    /// On screen at the previous sample / at this one.
    was: bool,
    live: bool,
}

fn staging(dir: &Path, game: Option<&Path>, opts: &Opts) -> Result<String> {
    let doc = Doc::load(dir)?;
    let game = Game::for_run(dir, game)?;
    let cfg = &game.cfg.checks;
    let to = opts.to.unwrap_or(doc.end).min(doc.end);
    let spans = scenes(&doc, opts);
    let mut ticks: Vec<u64> = (opts.from..=to)
        .step_by(cfg.sample_every.max(1) as usize)
        .collect();
    ticks.extend(doc.in_range(opts).map(|b| b.ev.tick).filter(|t| *t <= to));
    ticks.push(to);
    ticks.sort();
    ticks.dedup();
    let (run, replayed) = Run::replay_with(dir, &game, &ticks, true)?;
    let screen = Rect {
        x: 0.0,
        y: 0.0,
        w: f64::from(run.hello.screen.w),
        h: f64::from(run.hello.screen.h),
    };
    run.abandon();
    let samples = replayed.observed;
    if samples.iter().all(|s| s.layout.is_none()) {
        bail!(
            "projection staging needs the adapter capability `layout`; this adapter does not offer it"
        );
    }
    let full = opts.detail == Detail::Full;
    let mut out = doc.title("Staging", opts, "");
    for sp in &spans {
        let in_scene: Vec<&Sample> = samples
            .iter()
            .filter(|s| s.tick >= sp.start && (s.tick < sp.end || sp.end == to && s.tick == to))
            .collect();
        let _ = writeln!(
            out,
            "## {} {}\n",
            sp.title(),
            range_str(&doc, sp.start, sp.end)
        );
        let mut cast: BTreeMap<String, Cast> = BTreeMap::new();
        let mut overlaps: BTreeMap<String, (u64, String)> = BTreeMap::new();
        for s in &in_scene {
            let Some(l) = &s.layout else { continue };
            for c in cast.values_mut() {
                c.was = std::mem::take(&mut c.live);
            }
            for it in l
                .items
                .iter()
                .filter(|i| i.kind == LayoutKind::Sprite && overlap_area(&i.rect, &screen) > 0.0)
            {
                // On stage = a sprite backed by a perception entity (not a dialogue portrait), not a prop.
                let Some(e) = it
                    .entity
                    .as_ref()
                    .and_then(|id| s.perception.entities.iter().find(|e| &e.id == id))
                else {
                    continue;
                };
                if matches!(e.kind.as_str(), "prop" | "scenery") {
                    continue;
                }
                let ent = Some(e);
                let c = cast.entry(e.id.clone()).or_default();
                c.name = who(e);
                c.authored |= authored_name(e);
                if c.live {
                    continue; // one update per entity per sample
                }
                match c.stretches.last_mut() {
                    Some(last) if c.was => last.1 = s.tick,
                    _ => c.stretches.push((s.tick, s.tick)),
                }
                c.live = true;
                c.heights.push(it.rect.h);
                if let Some(e) = ent {
                    let pose = [
                        e.facing.map(|f| format!("{f:?}").to_lowercase()),
                        e.state
                            .as_ref()
                            .map(|v| v.as_str().map_or(v.to_string(), String::from)),
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join("/");
                    if c.poses.last().is_none_or(|p| p.1 != pose) {
                        c.poses.push((s.tick, pose));
                    }
                }
            }
            let text = |i: &LayoutItem| matches!(i.kind, LayoutKind::Label | LayoutKind::Prompt);
            let name = |i: &LayoutItem| format!("'{}'", i.text.as_deref().unwrap_or(&i.id));
            let texts: Vec<&LayoutItem> = l.items.iter().filter(|i| text(i)).collect();
            for (n, a) in texts.iter().enumerate() {
                for b in &texts[n + 1..] {
                    if overlap_area(&a.rect, &b.rect) > 4.0 {
                        overlaps
                            .entry(format!("{}|{}", a.id, b.id))
                            .or_insert((s.tick, format!("{} overlaps {}", name(a), name(b))));
                    }
                }
                for sp in l
                    .items
                    .iter()
                    .filter(|i| i.kind == LayoutKind::Sprite && i.entity != a.entity)
                {
                    let face = Rect {
                        h: sp.rect.h * cfg.face_fraction,
                        ..sp.rect
                    };
                    if overlap_area(&a.rect, &face) > 4.0 {
                        let ent = sp
                            .entity
                            .as_ref()
                            .and_then(|id| s.perception.entities.iter().find(|e| &e.id == id));
                        let who = ent.map_or_else(
                            || sp.entity.clone().unwrap_or_else(|| sp.id.clone()),
                            who,
                        );
                        overlaps
                            .entry(format!("{}|{}", a.id, sp.id))
                            .or_insert((s.tick, format!("{} sits on the face of {who}", name(a))));
                    }
                }
            }
        }
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        cast.values()
            .for_each(|c| *counts.entry(c.name.clone()).or_default() += 1);
        for (id, c) in cast.iter_mut().filter(|(_, c)| counts[&c.name] > 1) {
            c.name = format!("{} ({id})", c.name);
        }
        if cast.is_empty() {
            out += "_Nobody on screen at the sampled ticks._\n\n";
        } else {
            out += "| who | on screen | drawn height (px) |\n|---|---|---|\n";
            for c in cast.values_mut() {
                let name = format!("{}{}", c.name, if c.authored { "†" } else { "" });
                c.heights.sort_by(f64::total_cmp);
                let (lo, hi) = (c.heights[0], c.heights[c.heights.len() - 1]);
                let med = c.heights[c.heights.len() / 2];
                let h = if (hi - lo).abs() < 0.5 {
                    format!("{med:.0}")
                } else {
                    format!("{med:.0} ({lo:.0}–{hi:.0})")
                };
                let stretches = c
                    .stretches
                    .iter()
                    .map(|(a, b)| range_str(&doc, *a, *b))
                    .collect::<Vec<_>>()
                    .join(", ");
                let _ = writeln!(out, "| {name} | {stretches} | {h} |");
            }
            out += "\n";
        }
        if full {
            for c in cast.values() {
                let name = &c.name;
                let poses: Vec<String> = c
                    .poses
                    .iter()
                    .filter(|p| !p.1.is_empty())
                    .map(|(t, p)| format!("`{}` {p}", doc.clock(*t)))
                    .collect();
                if poses.len() > 1 {
                    let _ = writeln!(out, "- {name} poses: {}", poses.join(" → "));
                }
            }
        }
        // Entrances and exits, with where the sprite was.
        let sprite_at = |actor: &str, s: &Sample| -> Option<Rect> {
            let e = s
                .perception
                .entities
                .iter()
                .find(|e| actor == e.id || e.name.as_deref() == Some(actor))?;
            s.layout
                .as_ref()?
                .items
                .iter()
                .find(|i| {
                    i.kind == LayoutKind::Sprite && i.entity.as_deref() == Some(e.id.as_str())
                })
                .map(|i| i.rect)
        };
        let place = |r: Option<Rect>| match r.map(|r| (edge_or_place(&r, &screen, cfg.edge_px), r))
        {
            Some((Ok(edge), _)) => format!("the {edge} edge"),
            Some((Err(xy), _)) => format!("in place at ({xy})"),
            None => "not seen on screen".into(),
        };
        for b in doc
            .in_range(opts)
            .filter(|b| b.ev.tick >= sp.start && b.ev.tick < sp.end.max(sp.start + 1))
        {
            match &b.std {
                Some(StandardEvent::ActorEnter { actor, .. }) => {
                    let r = samples
                        .iter()
                        .filter(|s| s.tick >= b.ev.tick)
                        .find_map(|s| sprite_at(actor, s));
                    let w = place(r);
                    let w = if let Some(x) = w.strip_prefix("the ") {
                        format!("from the {}", x)
                    } else {
                        w
                    };
                    let _ = writeln!(
                        out,
                        "- `{}` **{}** enters {w}.{}",
                        doc.clock(b.ev.tick),
                        actor.to_uppercase(),
                        dag(b)
                    );
                }
                Some(StandardEvent::ActorExit { actor, .. }) => {
                    let r = samples
                        .iter()
                        .rev()
                        .filter(|s| s.tick <= b.ev.tick)
                        .find_map(|s| sprite_at(actor, s));
                    let w = place(r);
                    let w = if let Some(x) = w.strip_prefix("the ") {
                        format!("to the {}", x)
                    } else {
                        w
                    };
                    let _ = writeln!(
                        out,
                        "- `{}` **{}** exits {w}.{}",
                        doc.clock(b.ev.tick),
                        actor.to_uppercase(),
                        dag(b)
                    );
                }
                _ => {}
            }
        }
        let mut overlaps: Vec<_> = overlaps.into_values().collect();
        overlaps.sort();
        for (tick, line) in &overlaps {
            let _ = writeln!(out, "- `{}` overlap: {line}", doc.clock(*tick));
        }
        out += "\n";
    }
    Ok(with_footnote(out))
}

// ---------------------------------------------------------------- storyboard

fn storyboard(dir: &Path, game: Option<&Path>, opts: &Opts) -> Result<String> {
    let doc = Doc::load(dir)?;
    let game = Game::for_run(dir, game)?;
    if game.cfg.renderer().frames.is_none() {
        bail!(
            "projection storyboard needs a frames renderer: add `[renderer] frames = [...]` to {}",
            game.dir.join(crate::config::FILE).display()
        );
    }
    let half = u64::from(doc.header.tick_rate) / 2;
    let spans = scenes(&doc, opts);
    // (tick, caption) per panel, in reading order.
    let mut panels: Vec<(u64, String)> = vec![];
    let scene_panel = |sp: &Span| {
        let tick = (sp.start + half)
            .min(sp.end.saturating_sub(1))
            .max(sp.start);
        (tick, sp.title())
    };
    if let Some(sp) = spans.first().filter(|s| s.n == 0) {
        panels.push(scene_panel(sp));
    }
    let mut challenge: Option<String> = None;
    for b in doc.in_range(opts) {
        let t = b.ev.tick;
        let cap = match &b.std {
            Some(StandardEvent::Scene { .. }) => {
                if let Some(sp) = spans.iter().find(|s| s.n > 0 && s.start == t) {
                    panels.push(scene_panel(sp));
                }
                continue;
            }
            Some(StandardEvent::Attempt { challenge: c }) => {
                challenge = Some(c.clone());
                continue;
            }
            _ if opts.detail == Detail::Short => continue,
            Some(StandardEvent::ActorEnter { actor, from }) => {
                format!(
                    "{} enters{}.",
                    actor.to_uppercase(),
                    from.as_ref()
                        .map(|f| format!(" from the {f}"))
                        .unwrap_or_default()
                )
            }
            Some(StandardEvent::ActorExit { actor, to }) => {
                format!(
                    "{} exits{}.",
                    actor.to_uppercase(),
                    to.as_ref().map(|t| format!(" to {t}")).unwrap_or_default()
                )
            }
            Some(StandardEvent::DialogueLine { speaker, line, .. }) => {
                format!(
                    "{}: {line}",
                    speaker
                        .as_deref()
                        .map_or("(VOICE)".to_string(), str::to_uppercase)
                )
            }
            Some(StandardEvent::Choice {
                options, picked, ..
            }) => {
                let o: Vec<String> = if options.is_empty() {
                    vec![format!("**{picked}**")]
                } else {
                    options
                        .iter()
                        .map(|o| {
                            if o == picked {
                                format!("**{o}**")
                            } else {
                                o.clone()
                            }
                        })
                        .collect()
                };
                format!("CHOICE: {}", o.join(" / "))
            }
            Some(StandardEvent::Fail { challenge: c, .. }) => {
                let c = c
                    .clone()
                    .or_else(|| challenge.clone())
                    .map(|c| format!(" at **{c}**"))
                    .unwrap_or_default();
                format!("The player fails{c}")
            }
            Some(StandardEvent::Success { challenge: c }) => format!("The player clears **{c}**"),
            _ => continue,
        };
        panels.push((t, format!("{cap}{}", dag(b))));
    }
    if panels.is_empty() {
        bail!("nothing to storyboard in this range: no scenes or standard beats");
    }
    let mut ticks: Vec<u64> = panels.iter().map(|p| p.0).collect();
    ticks.sort();
    ticks.dedup();
    let (run, replayed) = Run::replay(dir, &game, &ticks)?;
    run.abandon();
    let present: BTreeMap<u64, Vec<String>> = replayed
        .observed
        .iter()
        .map(|s| {
            let mut names: Vec<String> = vec![];
            for n in s.perception.entities.iter().filter(|e| person(e)).map(who) {
                if !names.contains(&n) {
                    names.push(n);
                }
            }
            (s.tick, names)
        })
        .collect();
    crate::render::frames(&game, dir, &ticks, false)?;

    let mut out = doc.title("Storyboard", opts, "");
    for (tick, cap) in &panels {
        let alt = cap.replace(['*', '[', ']'], "");
        let who = present
            .get(tick)
            .filter(|w| !w.is_empty())
            .map(|w| format!(" · Present: {}.", w.join(", ")))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "### {cap}\n\n![{alt}](../private/frames/{tick}.png)\n\n`{}` · tick {tick}{who}\n",
            doc.clock(*tick)
        );
    }
    let path = std::path::absolute(dir)?
        .join("storyboard")
        .join("storyboard.md");
    std::fs::create_dir_all(path.parent().expect("has parent"))?;
    std::fs::write(&path, with_footnote(out))?;
    Ok(format!("{}\n", path.display()))
}
