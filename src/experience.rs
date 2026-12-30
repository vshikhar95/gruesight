//! EXPERIENCE lines: what the player's own trace shows about the
//! physics. The core joins the experimental flight events (`takeoff`, `apex`, `land`) with
//! `inputs.jsonl` and the autoplay decisions and renders short integer-math lines, `experience-text/0`.
//!
//! The text is a pure function of the run's files up to the observation tick (events `<= obs_tick`,
//! inputs, decisions, the segments' intervals), so live play, a fork, a resume and `export-imitation`
//! all build the same string. Nothing is kept in memory between calls.

use crate::facts::{Facts, declares_flights};
use crate::protocol::*;
use anyhow::Result;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

/// Recorded in the autoplay config segment next to the view renderer.
pub const RENDERER: &str = "experience-text/0";
/// Flights kept per hold bucket (tunable; ablate 1, 3, 6).
const K: usize = 3;
/// A bucket is this many frames of hold.
const BUCKET: u64 = 4;
const MAX_BUCKETS: usize = 4;
const MAX_FALLS: usize = 3;
/// The rule tag of the lines this module adds to a perception.
pub const RULE: &str = RENDERER;

/// A flight event as stored in the trace.
#[derive(Debug, Clone)]
pub struct Ev {
    pub tick: u64,
    pub kind: String,
    pub data: Value,
}

#[derive(Debug, Clone)]
pub struct Decision {
    pub tick: u64,
    pub buttons: Vec<String>,
}

/// Everything the renderer reads, as loaded from a run directory.
#[derive(Debug, Default)]
pub struct Source {
    pub hz: u64,
    pub events: Vec<Ev>,
    pub inputs: Vec<InputRecord>,
    pub decisions: Vec<Decision>,
    /// `(from_tick, interval_ticks)` per autoplay invocation, ascending.
    pub segments: Vec<(u64, u64)>,
    /// `act --experience-since-fork`: the fork tick. Flights taking off at or before it are not this session's, and a hold whose
    /// press began at or before it is unknown.
    pub since: Option<u64>,
}

/// The lines for `obs_tick`; empty when the channel is off or the adapter does not declare flights.
pub fn lines(dir: &Path, header: &Header, facts: Facts, obs_tick: u64) -> Result<Vec<String>> {
    lines_since(dir, header, facts, obs_tick, false)
}

/// Like `lines`; with `since_fork` a fork sees only its own flights: takeoffs after `header.parent.tick`,
/// holds from the inputs after it. No parent: unchanged.
pub fn lines_since(
    dir: &Path,
    header: &Header,
    facts: Facts,
    obs_tick: u64,
    since_fork: bool,
) -> Result<Vec<String>> {
    if !facts.experience || !declares_flights(&header.event_kinds) {
        return Ok(vec![]);
    }
    let since = if since_fork {
        header.parent.as_ref().map(|p| p.tick)
    } else {
        None
    };
    Ok(render(
        &load_since(dir, header.tick_rate, obs_tick, since)?,
        obs_tick,
    ))
}

pub fn load(dir: &Path, hz: u32, obs_tick: u64) -> Result<Source> {
    load_since(dir, hz, obs_tick, None)
}

fn load_since(dir: &Path, hz: u32, obs_tick: u64, since: Option<u64>) -> Result<Source> {
    let mut s = Source {
        hz: u64::from(hz),
        since,
        ..Source::default()
    };
    let trace = std::fs::read_to_string(dir.join(crate::run::TRACE))?;
    for line in trace.lines() {
        // cheap pre-filter: only flight and decision records are parsed
        if !["\"takeoff\"", "\"apex\"", "\"land\"", "\"decision\""]
            .iter()
            .any(|k| line.contains(k))
        {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let (Some(tick), Some(kind)) = (v["tick"].as_u64(), v["kind"].as_str()) else {
            continue;
        };
        if tick > obs_tick {
            continue;
        }
        match kind {
            "takeoff" | "apex" | "land" => s.events.push(Ev {
                tick,
                kind: kind.into(),
                data: v["data"].clone(),
            }),
            "decision" => {
                let buttons = v["data"]["buttons"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|b| b.as_str().map(String::from))
                    .collect();
                s.decisions.push(Decision { tick, buttons });
            }
            _ => {}
        }
    }
    s.inputs = crate::run::read_jsonl(&dir.join(crate::run::INPUTS))?;
    if let Ok(t) = std::fs::read_to_string(dir.join("autoplay").join(crate::autoplay::CONFIG))
        && let Ok(v) = serde_json::from_str::<Value>(&t)
    {
        for g in v["segments"].as_array().into_iter().flatten() {
            if let (Some(f), Some(i)) = (g["from_tick"].as_u64(), g["interval_ticks"].as_u64()) {
                s.segments.push((f, i));
            }
        }
    }
    Ok(s)
}

/// Held buttons per tick from the run-length-encoded inputs: the step ending at tick t holds that set.
struct Held<'a> {
    /// `(start, end)` per record: it holds ticks `start+1 ..= end`.
    span: Vec<(u64, u64)>,
    sets: Vec<&'a [String]>,
}

impl<'a> Held<'a> {
    fn new(inputs: &'a [InputRecord], upto: u64) -> Held<'a> {
        let (mut span, mut sets, mut t) = (vec![], vec![], 0u64);
        for i in inputs {
            if t >= upto {
                break;
            }
            let end = (t + u64::from(i.frames)).min(upto);
            span.push((t, end));
            sets.push(i.buttons.as_slice());
            t = end;
        }
        Held { span, sets }
    }

    fn idx(&self, t: u64) -> Option<usize> {
        if t == 0 {
            return None;
        }
        let i = self.span.partition_point(|(_, end)| *end < t);
        (i < self.span.len() && self.span[i].0 < t).then_some(i)
    }

    fn at(&self, t: u64) -> &[String] {
        self.idx(t).map_or(&[], |i| self.sets[i])
    }

    /// The contiguous hold of `b` that contains tick `t`: its first tick and the first tick after it
    /// without `b` (the end of the inputs counts as release).
    fn run_of(&self, b: &str, t: u64) -> Option<(u64, u64)> {
        let i = self
            .idx(t)
            .filter(|i| self.sets[*i].iter().any(|x| x == b))?;
        let has = |j: usize| self.sets[j].iter().any(|x| x == b);
        let (mut lo, mut hi) = (i, i);
        while lo > 0 && has(lo - 1) {
            lo -= 1;
        }
        while hi + 1 < self.span.len() && has(hi + 1) {
            hi += 1;
        }
        Some((self.span[lo].0 + 1, self.span[hi].1 + 1))
    }
}

/// One flight, closed by a `land` or by the next `takeoff`.
struct Flight {
    takeoff: u64,
    cause: String,
    x0: i64,
    y0: i64,
    apex_y: Option<i64>,
    /// The tick the apex was reached (`at_tick`; the event is stamped later).
    apex_at: Option<u64>,
    /// `(tick, x, y, hp_lost)` when closed by a `land`.
    land: Option<(u64, i64, i64, i64)>,
    /// The tick that closed it.
    end: u64,
    /// Closed by a later takeoff with no land and no apex: the adapter dropped it (death, pipe, level change),
    /// so its rise (0) and hold are not measurements. Kept in the list for `last_run`, left out of every count.
    dropped: bool,
}

fn num(d: &Value, k: &str) -> Option<i64> {
    d[k].as_i64()
}

/// Closed flights at or before `obs_tick`, in order. A flight still in the air is left out.
fn flights(src: &Source, obs_tick: u64) -> Vec<Flight> {
    // order inside a tick is land, takeoff, apex, ties by flight id; consumers pair by `flight`
    let mut evs: Vec<&Ev> = src.events.iter().filter(|e| e.tick <= obs_tick).collect();
    let rank = |k: &str| match k {
        "land" => 0,
        "takeoff" => 1,
        _ => 2,
    };
    evs.sort_by_key(|e| (e.tick, rank(&e.kind), e.data["flight"].as_i64()));
    let mut takeoffs: Vec<(u64, i64, &Ev)> = vec![];
    let (mut apex, mut land): (BTreeMap<i64, &Ev>, BTreeMap<i64, &Ev>) =
        (BTreeMap::new(), BTreeMap::new());
    for e in &evs {
        let Some(id) = e.data["flight"].as_i64() else {
            continue;
        };
        match e.kind.as_str() {
            "takeoff" => takeoffs.push((e.tick, id, e)),
            "apex" => {
                apex.insert(id, e);
            }
            _ => {
                land.insert(id, e);
            }
        }
    }
    let mut out = vec![];
    for (i, (tick, id, e)) in takeoffs.iter().enumerate() {
        if src.since.is_some_and(|s| *tick <= s) {
            continue; // inherited flight; its later apex/land are never looked up
        }
        let (Some(x0), Some(y0)) = (num(&e.data, "x"), num(&e.data, "y")) else {
            continue;
        };
        let next = takeoffs.get(i + 1).map(|n| n.0);
        let landed = land
            .get(id)
            .filter(|l| l.tick >= *tick && next.is_none_or(|n| l.tick <= n));
        // A flight an adapter dropped (death, pipe, level change) emits nothing; a much later takeoff must
        // not close it, or it would read as one absurdly long flight.
        // ponytail: 10 s cap; a dropped flight followed by a jump within 10 s still reads as one flight.
        let by_takeoff = next.filter(|n| n - tick <= 10 * src.hz.max(1));
        let (end, land) = match (landed, by_takeoff) {
            (Some(l), _) => (
                l.tick,
                Some((
                    l.tick,
                    num(&l.data, "x").unwrap_or(x0),
                    num(&l.data, "y").unwrap_or(y0),
                    num(&l.data, "hp_lost").unwrap_or(0),
                )),
            ),
            (None, Some(n)) => (n, None),
            _ => continue,
        };
        out.push(Flight {
            takeoff: *tick,
            cause: e.data["cause"].as_str().unwrap_or("other").to_string(),
            x0,
            y0,
            apex_y: apex.get(id).and_then(|a| num(&a.data, "y")),
            apex_at: apex.get(id).and_then(|a| a.data["at_tick"].as_u64()),
            dropped: land.is_none() && !apex.contains_key(id),
            land,
            end,
        });
    }
    out
}

/// Buttons that never count as the jump button.
const NOT_JUMP: [&str; 8] = [
    "up", "down", "left", "right", "start", "select", "pause", "menu",
];

/// The jump button's hold for a `jump` takeoff: `(button, press tick, hold frames)`, or `None` ("held ?").
/// J is the button whose press is the one the jump came from: the one named `jump`, else the only
/// non-d-pad, non-menu button held at the takeoff tick. If J was already held before the previous flight
/// ended (a landing, or the airborne takeoff that closed it: a stomp bounce), the press tick is unknown.
fn hold_of(
    held: &Held,
    f: &Flight,
    prev_end: Option<u64>,
    since: Option<u64>,
) -> Option<(String, u64, u64)> {
    let now = held.at(f.takeoff);
    let j = if now.iter().any(|b| b == "jump") {
        "jump".to_string()
    } else {
        let mut c = now.iter().filter(|b| !NOT_JUMP.contains(&b.as_str()));
        match (c.next(), c.next()) {
            (Some(b), None) => b.clone(),
            _ => return None,
        }
    };
    let (p, r) = held.run_of(&j, f.takeoff)?;
    if prev_end.is_some_and(|l| p < l) || since.is_some_and(|s| p <= s) {
        return None;
    }
    Some((j, p, r.min(f.end).saturating_sub(p)))
}

pub struct Jump {
    hold: u64,
    /// Ticks from the press to the apex, when the flight has one.
    apex_ticks: Option<u64>,
    /// `(decisions in the hold that held J, the decision interval in ticks)`.
    decisions: Option<(usize, u64)>,
    rose: i64,
    across: Option<i64>,
    /// Ended with a land; a flight closed by an airborne takeoff (a stomp bounce) was cut short.
    landed: bool,
}

/// Round half away from zero, tenths to whole tiles.
fn tiles(tenths: i64) -> i64 {
    if tenths >= 0 {
        (tenths + 5) / 10
    } else {
        -((-tenths + 5) / 10)
    }
}

fn tenths(t: i64) -> String {
    format!(
        "{}{}.{}",
        if t < 0 { "-" } else { "" },
        t.abs() / 10,
        t.abs() % 10
    )
}

/// Seconds from ticks, integer math, trailing zeros trimmed ("0.25").
fn seconds(ticks: u64, hz: u64) -> String {
    let ms = ticks * 1000 / hz.max(1);
    let (s, f) = (ms / 1000, ms % 1000);
    if f == 0 {
        s.to_string()
    } else {
        format!("{s}.{}", format!("{f:03}").trim_end_matches('0'))
    }
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

struct Collected {
    fl: Vec<Flight>,
    jumps: Vec<Jump>,
    unknown: usize,
    falls: Vec<(i64, i64)>,
}

fn collect(src: &Source, obs_tick: u64, held: &Held) -> Collected {
    let fl = flights(src, obs_tick);
    let (mut jumps, mut unknown): (Vec<Jump>, usize) = (vec![], 0);
    let mut falls: Vec<(i64, i64)> = vec![]; // (whole tiles, hp lost), in order
    let mut prev_end: Option<u64> = None;
    for f in fl.iter().filter(|f| !f.dropped) {
        match f.cause.as_str() {
            "jump" => match hold_of(held, f, prev_end, src.since) {
                Some((j, p, hold)) => {
                    // decisions whose first step lies in the hold: ticks p-1 ..= p+hold-2 (the step ending at p holds the press)
                    let (lo, hi) = (p.saturating_sub(1), (p + hold).saturating_sub(2));
                    let ds: Vec<&Decision> = src
                        .decisions
                        .iter()
                        .filter(|d| d.tick >= lo && d.tick <= hi && hold > 0)
                        .collect();
                    let interval = ds.first().and_then(|d| {
                        src.segments
                            .iter()
                            .rev()
                            .find(|(from, _)| *from <= d.tick)
                            .map(|s| s.1)
                    });
                    let yes = ds.iter().filter(|d| d.buttons.contains(&j)).count();
                    jumps.push(Jump {
                        hold,
                        apex_ticks: f.apex_at.map(|a| a.saturating_sub(p)),
                        decisions: interval.filter(|_| !ds.is_empty()).map(|i| (yes, i)),
                        rose: f.apex_y.map_or(0, |a| (f.y0 - a).max(0)),
                        across: f.land.map(|l| (l.1 - f.x0).abs()),
                        landed: f.land.is_some(),
                    });
                }
                None => unknown += 1,
            },
            "fall" => {
                if let Some((_, _, y, hp)) = f.land {
                    let drop = tiles(y - f.y0);
                    if drop >= 1 {
                        falls.push((drop, hp));
                    }
                }
            }
            _ => {}
        }
        prev_end = Some(f.end);
    }

    Collected {
        fl,
        jumps,
        unknown,
        falls,
    }
}

/// The value a claim key is checked against, in tenths of a tile, from the experience window of `src`
/// at `obs_tick`. `None` when no flight qualifies.
///
/// `full_*` use the best jump in the window: the largest rise (or distance across) of any jump that reached an apex.
/// (Until 2026-11-28 only flights held until their own apex counted. On Mari0 a 20-frame hold that rose 4.3 tiles peaks after
/// its release, so only short block bumps rising 2.2 qualified, and a correct "4.3" note was shown as contradicted.)
pub fn observed(src: &Source, obs_tick: u64, key: &str) -> Option<i64> {
    let held = Held::new(&src.inputs, obs_tick);
    let c = collect(src, obs_tick, &held);
    let full = || c.jumps.iter().filter(|j| j.apex_ticks.is_some());
    match key {
        "tap_rise" => {
            // a flight cut short by a stomp bounce did not show what a tap does
            let whole = || c.jumps.iter().filter(|j| j.landed);
            let shortest = whole().map(|j| j.hold / BUCKET).min()?;
            whole()
                .filter(|j| j.hold / BUCKET == shortest)
                .map(|j| j.rose)
                .max()
        }
        "full_jump_rise" => full().map(|j| j.rose).max(),
        "full_jump_across" => full().filter_map(|j| j.across).max(),
        _ => None,
    }
}

/// Claim keys and their tolerance in percent of the claimed value.
pub const CLAIMS: [(&str, i64); 3] = [
    ("tap_rise", 20),
    ("full_jump_rise", 10),
    ("full_jump_across", 15),
];

pub fn fmt_tenths(t: i64) -> String {
    tenths(t)
}

pub fn render(src: &Source, obs_tick: u64) -> Vec<String> {
    let held = Held::new(&src.inputs, obs_tick);
    let Collected {
        fl,
        jumps,
        unknown,
        falls,
    } = collect(src, obs_tick, &held);
    let hz = src.hz.max(1);
    let mut out = vec![];
    if jumps.is_empty() && unknown == 0 {
        out.push("EXPERIENCE jumps: none yet".to_string());
    } else {
        out.push(format!(
            "EXPERIENCE jumps ({K} per hold, best marked *): {}.",
            jumps_text(&jumps, unknown, hz)
        ));
    }
    if let Some(t) = falls_text(&falls) {
        out.push(format!("EXPERIENCE falls: {t}."));
    }
    if let Some((frames, d)) = last_run(&fl, &held) {
        out.push(format!(
            "EXPERIENCE run: {frames} frames covered {} tiles",
            tenths(d)
        ));
    }
    out
}

fn jumps_text(jumps: &[Jump], unknown: usize, hz: u64) -> String {
    // buckets by hold, the most recently seen MAX_BUCKETS kept, shown shortest hold first
    let mut by: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    for (i, j) in jumps.iter().enumerate() {
        by.entry(j.hold / BUCKET).or_default().push(i);
    }
    let mut buckets: Vec<(u64, Vec<usize>)> = by.into_iter().collect();
    buckets.sort_by_key(|(_, v)| std::cmp::Reverse(v.last().copied()));
    buckets.truncate(MAX_BUCKETS);
    buckets.sort_by_key(|(b, _)| *b);
    // per bucket: the last K flights plus the best so far (highest rose, the earliest on a tie), in time order
    let mut shown: Vec<Vec<usize>> = vec![];
    for (_, v) in &buckets {
        let best = v.iter().copied().fold(None::<usize>, |b, i| {
            if b.is_none_or(|b| jumps[i].rose > jumps[b].rose) {
                Some(i)
            } else {
                b
            }
        });
        let mut keep: Vec<usize> = v[v.len().saturating_sub(K)..].to_vec();
        keep.extend(best.filter(|b| !keep.contains(b)));
        keep.sort_unstable();
        shown.push(keep);
    }
    // the star goes to the single best flight on show
    let star = shown.iter().flatten().copied().fold(None::<usize>, |b, i| {
        if b.is_none_or(|b| jumps[i].rose > jumps[b].rose) {
            Some(i)
        } else {
            b
        }
    });
    let text = |j: &Jump, star: bool| {
        let dec = j
            .decisions
            .map(|(y, i)| format!(" ({y} yes at {} s)", seconds(i, hz)))
            .unwrap_or_default();
        let across = j
            .across
            .map(|a| format!(", {} tiles across", tenths(a)))
            .unwrap_or_default();
        format!(
            "held {} {}{dec}: rose {} tiles{}{across}",
            j.hold,
            if j.hold == 1 { "frame" } else { "frames" },
            tenths(j.rose),
            if star { "*" } else { "" }
        )
    };
    let mut parts: Vec<String> = vec![];
    for keep in &shown {
        // identical flights collapse into "(n times)"
        let mut groups: Vec<(String, usize, bool)> = vec![];
        for &i in keep {
            let (plain, is_star) = (text(&jumps[i], false), Some(i) == star);
            match groups.iter_mut().find(|g| g.0 == plain) {
                Some(g) => {
                    g.1 += 1;
                    g.2 |= is_star;
                }
                None => groups.push((plain, 1, is_star)),
            }
        }
        for (plain, n, is_star) in groups {
            let i = keep
                .iter()
                .copied()
                .find(|&i| text(&jumps[i], false) == plain)
                .unwrap_or(0);
            let t = if is_star {
                text(&jumps[i], true)
            } else {
                plain
            };
            parts.push(if n > 1 { format!("{t} ({n} times)") } else { t });
        }
    }
    if unknown > 0 {
        parts.push(format!(
            "{}, hold unknown",
            plural(unknown, "flight", "flights")
        ));
    }
    parts.join("; ")
}

fn falls_text(falls: &[(i64, i64)]) -> Option<String> {
    // the last MAX_FALLS distinct outcomes (most recently seen), shortest drop first
    let mut kinds: Vec<((i64, i64), usize, usize)> = vec![]; // (outcome, count, last index)
    for (i, f) in falls.iter().enumerate() {
        match kinds.iter_mut().find(|k| k.0 == *f) {
            Some(k) => (k.1, k.2) = (k.1 + 1, i),
            None => kinds.push((*f, 1, i)),
        }
    }
    kinds.sort_by_key(|k| std::cmp::Reverse(k.2));
    kinds.truncate(MAX_FALLS);
    kinds.sort_by_key(|k| k.0);
    (!kinds.is_empty()).then(|| {
        kinds
            .iter()
            .map(|((tiles, hp), n, _)| {
                let hurt = if *hp > 0 {
                    format!("lost {hp} hp")
                } else {
                    "no damage".into()
                };
                let times = if *n > 1 {
                    format!(" ({n} times)")
                } else {
                    String::new()
                };
                format!(
                    "dropped {} {}, {hurt}{times}",
                    tiles,
                    if *tiles == 1 { "tile" } else { "tiles" }
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    })
}

/// The last grounded stretch with one constant horizontal button, from the position where a flight
/// landed to where the next one took off (`takeoff` carries the last grounded position): `(frames, tenths covered)`.
fn last_run(fl: &[Flight], held: &Held) -> Option<(u64, i64)> {
    fl.windows(2).rev().find_map(|w| {
        let (l, next) = (w[0].land?, &w[1]);
        let (from, to) = (l.0, next.takeoff.checked_sub(1)?);
        if to <= from {
            return None;
        }
        let dir = |t: u64| -> Option<&str> {
            let s = held.at(t);
            let (a, b) = (
                s.iter().any(|b| b == "left"),
                s.iter().any(|b| b == "right"),
            );
            match (a, b) {
                (true, false) => Some("left"),
                (false, true) => Some("right"),
                _ => None,
            }
        };
        let d0 = dir(from + 1)?;
        ((from + 2..=to).all(|t| dir(t) == Some(d0))).then(|| (to - from, (next.x0 - l.1).abs()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(tick: u64, kind: &str, data: Value) -> Ev {
        Ev {
            tick,
            kind: kind.into(),
            data,
        }
    }

    fn inp(b: &[&str], frames: u32) -> InputRecord {
        InputRecord {
            buttons: b.iter().map(|s| s.to_string()).collect(),
            frames,
        }
    }

    /// A flight of `hold` frames of jump from standing at tick `t`: rise `rose` tenths, lands `air` ticks later.
    fn jump(id: i64, t: u64, rose: i64, air: u64, across: i64) -> Vec<Ev> {
        vec![
            ev(
                t,
                "takeoff",
                json!({"flight": id, "x": 100, "y": 85, "cause": "jump"}),
            ),
            ev(
                t + air / 2,
                "apex",
                json!({"flight": id, "x": 100, "y": 85 - rose, "at_tick": t + air / 2 - 1}),
            ),
            ev(
                t + air,
                "land",
                json!({"flight": id, "x": 100 + across, "y": 85}),
            ),
        ]
    }

    #[test]
    fn full_jump_rise_is_the_best_jump_not_only_jumps_held_past_their_apex() {
        // the Mari0 seed 1 case: two 4-frame bumps rising 2.2 (apex reached while held) and a 20-frame hold rising 4.3
        // whose apex comes after the release
        let mut s = Source {
            hz: 60,
            ..Source::default()
        };
        s.inputs = vec![
            inp(&["jump"], 4),
            inp(&[], 46),
            inp(&["jump"], 4),
            inp(&[], 46),
            inp(&["jump"], 20),
            inp(&[], 80),
        ];
        s.events = [
            jump(1, 1, 22, 6, 10),
            jump(2, 51, 22, 6, 10),
            jump(3, 101, 43, 60, 50),
        ]
        .concat();
        assert_eq!(observed(&s, 200, "full_jump_rise"), Some(43));
        assert_eq!(observed(&s, 200, "full_jump_across"), Some(50));
        // no jump with an apex in the window: nothing to check against (unchecked, never contradicted)
        let mut none = Source {
            hz: 60,
            ..Source::default()
        };
        none.inputs = vec![inp(&["jump"], 4), inp(&[], 46)];
        none.events = vec![
            ev(
                1,
                "takeoff",
                json!({"flight": 1, "x": 100, "y": 85, "cause": "jump"}),
            ),
            ev(8, "land", json!({"flight": 1, "x": 101, "y": 85})),
        ];
        assert_eq!(observed(&none, 40, "full_jump_rise"), None);
    }

    #[test]
    fn a_death_mid_jump_is_no_flight_and_a_stomp_bounce_has_no_hold() {
        // Mari0 seeds: a jump cut short by death (no apex, no land) was shown as "held 20 frames: rose 0.0 tiles"
        // once the next life took off; a stomp bounce inherited the hold of the press made before it.
        let mut s = Source {
            hz: 60,
            ..Source::default()
        };
        s.inputs = vec![
            inp(&["jump"], 20),
            inp(&[], 179),
            inp(&["jump"], 30),
            inp(&[], 80),
        ];
        s.events = vec![ev(
            1,
            "takeoff",
            json!({"flight": 1, "x": 100, "y": 85, "cause": "jump"}),
        )];
        s.events.extend(jump(2, 200, 41, 40, 0));
        let l = render(&s, 300);
        assert_eq!(
            l[0],
            "EXPERIENCE jumps (3 per hold, best marked *): held 30 frames: rose 4.1 tiles*, 0.0 tiles across."
        );
        assert_eq!(observed(&s, 300, "tap_rise"), Some(41));
        // jump 1 rises 2.2 and is stomped on the way down (closed by the bounce's takeoff, stamped with its apex); the bounce
        // takeoff is mid-air at y 74 and rises 0.8
        let mut b = Source {
            hz: 60,
            ..Source::default()
        };
        b.inputs = vec![inp(&["jump"], 40), inp(&[], 100)];
        b.events = vec![
            ev(
                1,
                "takeoff",
                json!({"flight": 1, "x": 100, "y": 85, "cause": "jump"}),
            ),
            ev(
                20,
                "apex",
                json!({"flight": 1, "x": 100, "y": 63, "at_tick": 9}),
            ),
            ev(
                20,
                "takeoff",
                json!({"flight": 2, "x": 105, "y": 74, "cause": "jump"}),
            ),
            ev(
                30,
                "apex",
                json!({"flight": 2, "x": 105, "y": 66, "at_tick": 29}),
            ),
            ev(50, "land", json!({"flight": 2, "x": 110, "y": 85})),
        ];
        assert_eq!(
            render(&b, 140)[0],
            "EXPERIENCE jumps (3 per hold, best marked *): held 19 frames: rose 2.2 tiles*; 1 flight, hold unknown."
        );
        // the cut-short flight says nothing about a tap
        assert_eq!(observed(&b, 140, "tap_rise"), None);
        assert_eq!(observed(&b, 140, "full_jump_rise"), Some(22));
    }

    #[test]
    fn a_press_made_before_the_last_landing_has_no_known_hold() {
        // one unbroken press of 100 frames across two flights, and a hold split over two input records with other buttons
        let mut s = Source {
            hz: 60,
            ..Source::default()
        };
        s.inputs = vec![inp(&["jump"], 100), inp(&[], 100)];
        s.events = [jump(1, 1, 30, 20, 0), jump(2, 40, 30, 20, 0)].concat();
        assert_eq!(
            render(&s, 150)[0],
            "EXPERIENCE jumps (3 per hold, best marked *): held 20 frames: rose 3.0 tiles*, 0.0 tiles across; 1 flight, hold unknown."
        );
        s.inputs = vec![
            inp(&["right", "jump"], 12),
            inp(&["jump"], 8),
            inp(&[], 100),
        ];
        s.events = jump(1, 1, 30, 40, 5);
        assert!(render(&s, 150)[0].contains("held 20 frames: rose 3.0 tiles*, 0.5 tiles across"));
    }

    #[test]
    fn cold_start_then_three_buckets_with_decisions() {
        let mut s = Source {
            hz: 50,
            ..Source::default()
        };
        assert_eq!(render(&s, 0), ["EXPERIENCE jumps: none yet"]);
        // ticks: 1 idle .. tap at 10 (1 frame), idle, hold 13 at 100, idle, hold 39 at 200, idle
        s.inputs = vec![
            inp(&[], 9),
            inp(&["jump"], 1),
            inp(&[], 89),
            inp(&["jump"], 13),
            inp(&[], 86),
            inp(&["jump"], 39),
            inp(&[], 60),
        ];
        s.events = [
            jump(1, 10, 13, 30, 20),
            jump(2, 100, 17, 40, 38),
            jump(3, 200, 30, 60, 41),
        ]
        .concat();
        s.decisions = vec![Decision {
            tick: 99,
            buttons: vec!["jump".into()],
        }];
        s.segments = vec![(0, 12)];
        let l = render(&s, 300);
        assert_eq!(l.len(), 1, "{l:?}");
        assert_eq!(
            l[0],
            "EXPERIENCE jumps (3 per hold, best marked *): held 1 frame: rose 1.3 tiles, 2.0 tiles across; \
             held 13 frames (1 yes at 0.24 s): rose 1.7 tiles, 3.8 tiles across; held 39 frames: rose 3.0 tiles*, 4.1 tiles across."
        );
        // only flights closed at or before the observation tick, and their lines are the same with the future cut off
        assert_eq!(
            render(&s, 120)[0],
            "EXPERIENCE jumps (3 per hold, best marked *): held 1 frame: rose 1.3 tiles*, 2.0 tiles across."
        );
        let mut cut = Source {
            hz: 50,
            ..Source::default()
        };
        cut.inputs = s.inputs.clone();
        cut.events = s.events.iter().filter(|e| e.tick <= 120).cloned().collect();
        assert_eq!(render(&cut, 120), render(&s, 120));
    }

    #[test]
    fn same_flights_collapse_unknown_holds_count_and_falls_group() {
        let mut s = Source {
            hz: 60,
            ..Source::default()
        };
        s.inputs = vec![
            inp(&["jump"], 2),
            inp(&[], 48),
            inp(&["jump"], 2),
            inp(&[], 48),
            inp(&["right"], 20),
        ];
        // two identical jumps; a jump with no button pressed at its takeoff (hold unknown)
        s.events = [jump(1, 1, 17, 20, 38), jump(2, 51, 17, 20, 38)].concat();
        s.events.extend(jump(3, 90, 10, 10, 0));
        s.events.push(ev(
            120,
            "takeoff",
            json!({"flight": 4, "x": 50, "y": 85, "cause": "fall"}),
        ));
        s.events.push(ev(
            150,
            "land",
            json!({"flight": 4, "x": 52, "y": 115, "hp_lost": 1}),
        ));
        s.events.push(ev(
            160,
            "takeoff",
            json!({"flight": 5, "x": 70, "y": 85, "cause": "fall"}),
        ));
        s.events.push(ev(
            190,
            "land",
            json!({"flight": 5, "x": 72, "y": 115, "hp_lost": 1}),
        ));
        let l = render(&s, 200);
        assert_eq!(
            l[0],
            "EXPERIENCE jumps (3 per hold, best marked *): held 2 frames: rose 1.7 tiles*, 3.8 tiles across (2 times); 1 flight, hold unknown."
        );
        assert_eq!(
            l[1],
            "EXPERIENCE falls: dropped 3 tiles, lost 1 hp (2 times)."
        );
    }

    #[test]
    fn run_line_needs_a_constant_horizontal_button_between_a_landing_and_the_next_takeoff() {
        let mut s = Source {
            hz: 60,
            ..Source::default()
        };
        // land at 10 (x 100), run right ticks 11..=30, take off at 31 from x 140
        s.inputs = vec![
            inp(&["jump"], 3),
            inp(&[], 7),
            inp(&["right"], 20),
            inp(&["right", "jump"], 5),
            inp(&[], 40),
        ];
        s.events = vec![
            ev(
                1,
                "takeoff",
                json!({"flight": 1, "x": 90, "y": 85, "cause": "jump"}),
            ),
            ev(10, "land", json!({"flight": 1, "x": 100, "y": 85})),
            ev(
                31,
                "takeoff",
                json!({"flight": 2, "x": 140, "y": 85, "cause": "jump"}),
            ),
            ev(50, "land", json!({"flight": 2, "x": 160, "y": 85})),
        ];
        let l = render(&s, 80);
        assert_eq!(
            l.last().unwrap(),
            "EXPERIENCE run: 20 frames covered 4.0 tiles",
            "{l:?}"
        );
        // a stretch with no horizontal button is not a run
        s.inputs = vec![inp(&["jump"], 3), inp(&[], 80)];
        assert!(!render(&s, 80).iter().any(|l| l.contains("run")));
    }

    #[test]
    fn a_dropped_flight_is_not_closed_by_a_much_later_takeoff() {
        let mut s = Source {
            hz: 60,
            ..Source::default()
        };
        s.inputs = vec![inp(&["jump"], 3), inp(&[], 2000)];
        s.events = vec![
            ev(
                1,
                "takeoff",
                json!({"flight": 1, "x": 90, "y": 85, "cause": "jump"}),
            ),
            ev(
                1500,
                "takeoff",
                json!({"flight": 2, "x": 10, "y": 85, "cause": "jump"}),
            ),
        ];
        assert_eq!(render(&s, 2000), ["EXPERIENCE jumps: none yet"]);
    }

    #[test]
    fn number_formats() {
        assert_eq!(
            (tenths(17), tenths(-5), tenths(0)),
            ("1.7".into(), "-0.5".into(), "0.0".into())
        );
        assert_eq!((tiles(25), tiles(24), tiles(-25), tiles(30)), (3, 2, -3, 3));
        assert_eq!(
            (
                seconds(15, 60),
                seconds(12, 60),
                seconds(60, 60),
                seconds(5, 50)
            ),
            ("0.25".into(), "0.2".into(), "1".into(), "0.1".into())
        );
    }

    #[test]
    fn since_fork_hides_a_flight_in_the_air_at_the_fork_and_makes_a_straddling_hold_unknown() {
        let fork = 100;
        // (a) flight 1 took off at 90 (held 90-109) and is in the air at the fork; its apex and land come after it.
        // Flight 2 is the session's own: press 150-159, takeoff 150.
        let mut s = Source {
            hz: 60,
            since: Some(fork),
            ..Source::default()
        };
        s.inputs = vec![
            inp(&[], 89),
            inp(&["jump"], 20),
            inp(&[], 40),
            inp(&["jump"], 10),
            inp(&[], 60),
        ];
        s.events = vec![
            ev(
                90,
                "takeoff",
                json!({"flight": 1, "x": 100, "y": 85, "cause": "jump"}),
            ),
            ev(
                105,
                "apex",
                json!({"flight": 1, "x": 100, "y": 60, "at_tick": 104}),
            ),
            ev(130, "land", json!({"flight": 1, "x": 120, "y": 85})),
        ];
        assert_eq!(render(&s, 140), ["EXPERIENCE jumps: none yet"]);
        s.events.extend(jump(2, 150, 30, 20, 8));
        assert_eq!(
            render(&s, 200)[0],
            "EXPERIENCE jumps (3 per hold, best marked *): held 10 frames: rose 3.0 tiles*, 0.8 tiles across."
        );
        s.since = None; // off: the inherited flight shows as before
        assert!(render(&s, 200)[0].contains("held 20 frames: rose 2.5 tiles"));
        // (b) the press began at 95 (before the fork); the stomp bounce takes off at 110 (after it): hold unknown, not 91 frames
        let mut b = Source {
            hz: 60,
            since: Some(fork),
            ..Source::default()
        };
        b.inputs = vec![inp(&[], 94), inp(&["jump"], 40), inp(&[], 60)];
        b.events = vec![
            ev(
                110,
                "takeoff",
                json!({"flight": 2, "x": 105, "y": 74, "cause": "jump"}),
            ),
            ev(
                125,
                "apex",
                json!({"flight": 2, "x": 105, "y": 60, "at_tick": 124}),
            ),
            ev(135, "land", json!({"flight": 2, "x": 110, "y": 85})),
        ];
        assert_eq!(
            render(&b, 150)[0],
            "EXPERIENCE jumps (3 per hold, best marked *): 1 flight, hold unknown."
        );
    }
}
