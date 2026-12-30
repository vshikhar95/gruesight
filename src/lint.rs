//! `playtrace lint <game>`: adapter bring-up without a run. Two fresh processes run the same
//! scripted session; every payload is checked against the protocol types and rules, and the two
//! processes' hashes are compared tick by tick. `--probes` (bottom of this file) runs fixed edge cases instead.

use crate::adapter::{Adapter, Refused, check_events, validate_hello};
use crate::command::MAX_COMMAND_SECS;
use crate::config::Game;
use crate::deadline::Watch;
use crate::dump::first_difference;
use crate::protocol::*;
use anyhow::{Context, Result, bail, ensure};
use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_path_to_error::Segment;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

struct Check {
    name: &'static str,
    hint: &'static str,
    problems: Vec<String>,
}

#[derive(Default)]
struct Lint {
    checks: Vec<Check>,
    /// Advice that never fails the lint (told tags; notebook health).
    warnings: Vec<String>,
}

impl Lint {
    /// Register `name` (first use fixes its hint) and record `problem` if any (once).
    fn note(&mut self, name: &'static str, hint: &'static str, problem: Option<String>) {
        let i = match self.checks.iter().position(|c| c.name == name) {
            Some(i) => i,
            None => {
                self.checks.push(Check {
                    name,
                    hint,
                    problems: vec![],
                });
                self.checks.len() - 1
            }
        };
        if let Some(p) = problem
            && !self.checks[i].problems.contains(&p)
        {
            self.checks[i].problems.push(p);
        }
    }

    /// Print the checklist; true if anything failed.
    fn print(&self) -> bool {
        for c in &self.checks {
            if c.problems.is_empty() {
                println!("✓ {}", c.name);
                continue;
            }
            println!("✗ {}", c.name);
            for p in &c.problems {
                for (i, line) in p.lines().enumerate() {
                    println!("    {}{line}", if i == 0 { "" } else { "  " });
                }
            }
            println!("    hint: {}", c.hint);
        }
        for w in &self.warnings {
            println!("! warning: {w}");
        }
        let failed = self
            .checks
            .iter()
            .filter(|c| !c.problems.is_empty())
            .count();
        println!("{} checks, {failed} failed", self.checks.len());
        failed > 0
    }
}

/// Deserialize `v` as `T`, reporting every field problem rather than the first: after each
/// failure the offending value is cut out and parsing retried. The value is `Some` only when
/// nothing was wrong.
fn parse_all<T: DeserializeOwned>(v: &Value) -> (Option<T>, Vec<String>) {
    let (mut v, mut problems, mut cut) = (v.clone(), vec![], vec![]);
    for _ in 0..32 {
        let e = match serde_path_to_error::deserialize::<_, T>(v.clone()) {
            Ok(t) => return (problems.is_empty().then_some(t), problems),
            Err(e) => e,
        };
        let (path, msg) = (e.path().to_string(), e.inner().to_string());
        // Missing only because we cut it out above: cut the parent too (already reported), go on.
        let knock_on = cut
            .iter()
            .any(|k: &String| msg.contains(&format!("missing field `{k}`")));
        if !knock_on {
            problems.push(if path == "." {
                msg
            } else {
                format!("{path}: {msg}")
            });
        }
        match remove_at(&mut v, e.path()) {
            Some(key) => cut.push(key),
            None => break,
        }
    }
    (None, problems)
}

/// Remove the value at `path`; returns its map key (empty for an array element).
fn remove_at(v: &mut Value, path: &serde_path_to_error::Path) -> Option<String> {
    let segs: Vec<&Segment> = path.iter().collect();
    let (last, parents) = segs.split_last()?;
    let mut cur = v;
    for s in parents {
        cur = match (s, cur) {
            (Segment::Map { key }, Value::Object(o)) => o.get_mut(key)?,
            (Segment::Seq { index }, Value::Array(a)) => a.get_mut(*index)?,
            _ => return None,
        };
    }
    match (last, cur) {
        (Segment::Map { key }, Value::Object(o)) => o.remove(key).map(|_| key.clone()),
        (Segment::Seq { index }, Value::Array(a)) if *index < a.len() => {
            a.remove(*index);
            Some(String::new())
        }
        _ => None,
    }
}

/// Send `op`, parse the payload as `T` under check `name`; `None` if the call or parse failed.
fn get<T: DeserializeOwned>(
    l: &mut Lint,
    a: &mut Adapter,
    name: &'static str,
    hint: &'static str,
    op: Op,
) -> Option<T> {
    let v = match a.raw(op) {
        Ok(v) => v,
        Err(e) => {
            l.note(name, hint, Some(format!("{e:#}")));
            return None;
        }
    };
    let (t, problems) = parse_all::<T>(&v);
    l.note(name, hint, None);
    for p in problems {
        l.note(name, hint, Some(p));
    }
    t
}

struct Snap {
    tick: u64,
    hash: String,
    dump: Option<String>,
}

const HELLO: &str = "hello: every field valid";
const H_HELLO: &str = "fix the named fields; integers must be JSON integers (30, not 30.0); see schema/hello_response.json";
const H_RESET: &str =
    "reset must answer {tick: 0} (+ optional events, all at tick 0, declared kinds)";
const H_STEP: &str =
    "step must answer {tick: previous + frames, events}; see schema/step_response.json";
const H_EVENTS: &str = "declare every kind in hello.event_kinds; event ticks in previous+1..=tick, non-decreasing; mapped kinds carry the standard fields";
const H_PERCEIVE: &str = "see schema/perceive_response.json; t_ms = tick * 1000 / tick_rate";
const H_LAYOUT: &str = "see schema/layout_response.json";
const H_HASH: &str =
    "state_hash answers {tick, hash} for the current tick; see schema/state_hash_response.json";
const H_DUMP: &str =
    "state_dump answers {tick, dump} for the current tick; see schema/state_dump_response.json";
const H_PURE: &str = "perceive, layout and state_dump must not change the simulation (no \"since last look\" buffers)";
const H_DET: &str = "look for iteration over unordered tables, clocks, addresses, uncontrolled RNG (PROTOCOL.md), or a step that is not split-invariant (process B ran every step as two halves); `state_dump` shows the differing field";
const H_QUIT: &str = "answer quit with {} and exit with status 0";
const MOVES: &str = "move checks: known-good inputs end on their recorded tick and state hash";
const H_MOVES: &str = "the game or the adapter's state changed, or move-checks.json is wrong; replay the steps with `act` and look before updating any expected value";

/// Lint the game in `dir`; true if any check failed.
pub fn run(dir: &Path) -> Result<bool> {
    let game = Game::load(dir)?;
    let workdir = game.live_workdir();
    let mut l = Lint::default();
    let mut a = Adapter::spawn_raw(&game.cfg.adapter, &workdir)?;
    let Some(hello) = hello(&mut l, &mut a) else {
        return Ok(l.print());
    };
    l.warnings.extend(told_warnings(&hello));
    l.warnings.extend(crate::notebook::lint_warnings(&game));
    let snaps_a = session(&mut l, &game, &hello, a, false);
    let mut b = Adapter::spawn_raw(&game.cfg.adapter, &workdir)?;
    let _: Option<Hello> = get(&mut l, &mut b, HELLO, H_HELLO, Op::Hello);
    let snaps_b = session(&mut l, &game, &hello, b, true);
    let mut diff = None;
    for (x, y) in snaps_a.iter().zip(&snaps_b) {
        if x.hash != y.hash {
            let mut m = format!(
                "hashes differ between processes at tick {}: A {}, B {}",
                x.tick, x.hash, y.hash
            );
            if let (Some(dx), Some(dy)) = (&x.dump, &y.dump) {
                m += &format!("\n{}", first_difference(dx, dy).unwrap_or_default());
            }
            diff = Some(m);
            break;
        }
    }
    if snaps_a.len() > 1 && snaps_b.len() > 1 {
        l.note(
            "deterministic and split-invariant: two processes, same hashes at every tick",
            H_DET,
            diff,
        );
    }
    match crate::movecheck::run(&game) {
        Ok(None) => {}
        Ok(Some(r)) => {
            println!(
                "move checks: {} of {} match",
                r.total - r.problems.len(),
                r.total
            );
            l.note(MOVES, H_MOVES, None);
            for p in r.problems {
                l.note(MOVES, H_MOVES, Some(p));
            }
        }
        Err(e) => l.note(MOVES, H_MOVES, Some(format!("{e:#}"))),
    }
    Ok(l.print())
}

/// Told tagging (11.1): a hint with a near-miss prefix, or untagged with a digit next to a unit or physics word.
fn told_warnings(h: &Hello) -> Vec<String> {
    use crate::facts::{near_miss, untagged_number};
    let mut out = vec![];
    for hint in &h.hints {
        if let Some(p) = near_miss(hint) {
            out.push(format!("hint {hint:?} looks like a tag but is not exactly {p:?} (case-sensitive, one space), so it shows as plain text"));
        } else if untagged_number(hint) {
            out.push(format!("hint {hint:?} has a number next to a unit or physics word but no `told: ` tag; if it says how the world responds, tag it"));
        }
    }
    out
}

fn hello(l: &mut Lint, a: &mut Adapter) -> Option<Hello> {
    const NAME: &str = HELLO;
    let v = match a.raw(Op::Hello) {
        Ok(v) => v,
        Err(e) => {
            l.note(NAME, H_HELLO, Some(format!("{e:#}")));
            return None;
        }
    };
    let (h, problems) = parse_all::<Hello>(&v);
    l.note(NAME, H_HELLO, None);
    for p in problems {
        l.note(NAME, H_HELLO, Some(p));
    }
    let h = h?;
    if let Err(e) = validate_hello(&h) {
        l.note(NAME, H_HELLO, Some(format!("{e:#}")));
    }
    (!h.starts.is_empty()).then_some(h)
}

/// The scripted session: reset (starts[0], seed 0), 10 idle frames, each button held 5 frames,
/// 30 idle frames. With `split`, every step goes out as two halves. Hash (and dump) after
/// every script step; perceive/layout after the first and last.
fn session(l: &mut Lint, game: &Game, hello: &Hello, mut a: Adapter, split: bool) -> Vec<Snap> {
    let mut snaps = vec![];
    let _ = drive(l, game, hello, &mut a, split, &mut snaps);
    match a.quit() {
        Ok(()) => l.note("quit: clean exit", H_QUIT, None),
        Err(e) => l.note("quit: clean exit", H_QUIT, Some(format!("{e:#}"))),
    }
    snaps
}

fn drive(
    l: &mut Lint,
    game: &Game,
    hello: &Hello,
    a: &mut Adapter,
    split: bool,
    snaps: &mut Vec<Snap>,
) -> Option<()> {
    let settings = match crate::run::merge_settings(hello, &game.cfg.settings) {
        Ok(s) => s,
        Err(e) => {
            l.note(
                "reset: tick 0, valid opening events",
                H_RESET,
                Some(format!("{e:#}")),
            );
            return None;
        }
    };
    const RESET: &str = "reset: tick 0, valid opening events";
    let r: ResetResponse = get(
        l,
        a,
        RESET,
        H_RESET,
        Op::Reset {
            seed: 0,
            start: hello.starts[0].clone(),
            settings,
        },
    )?;
    if r.tick != 0 {
        l.note(
            RESET,
            H_RESET,
            Some(format!("reset answered tick {}, expected 0", r.tick)),
        );
    }
    if let Err(e) = check_events(hello, &r.events, 0, 0) {
        l.note(RESET, H_RESET, Some(format!("{e:#}")));
    }
    let mut tick = 0;
    snap(l, hello, a, tick, false, snaps)?;
    let mut script: Vec<(Vec<String>, u32)> = vec![(vec![], 10)];
    script.extend(hello.buttons.iter().map(|b| (vec![b.clone()], 5)));
    script.push((vec![], 30));
    let last = script.len() - 1;
    for (n, (buttons, frames)) in script.into_iter().enumerate() {
        let parts = if split && frames >= 2 {
            vec![frames / 2, frames - frames / 2]
        } else {
            vec![frames]
        };
        for f in parts {
            let r: StepResponse = get(
                l,
                a,
                "step: tick = previous + frames",
                H_STEP,
                Op::Step {
                    buttons: buttons.clone(),
                    frames: f,
                },
            )?;
            let end = tick + u64::from(f);
            let tick_ok = (r.tick == end).then_some(()).ok_or_else(|| {
                format!(
                    "step of {f} frames from tick {tick} answered tick {}, expected {end}",
                    r.tick
                )
            });
            l.note("step: tick = previous + frames", H_STEP, tick_ok.err());
            let ev = check_events(hello, &r.events, tick + 1, end);
            l.note(
                "step: events in range, declared kinds, standard data",
                H_EVENTS,
                ev.err().map(|e| format!("{e:#}")),
            );
            tick = end;
        }
        snap(l, hello, a, tick, n == 0 || n == last, snaps)?;
    }
    Some(())
}

/// Hash (and dump) at `tick`, optionally perceive/layout, then re-hash to prove observation is pure.
fn snap(
    l: &mut Lint,
    hello: &Hello,
    a: &mut Adapter,
    tick: u64,
    observe: bool,
    snaps: &mut Vec<Snap>,
) -> Option<()> {
    let h: StateHashResponse = get(
        l,
        a,
        "state_hash: valid, current tick",
        H_HASH,
        Op::StateHash,
    )?;
    let at = |l: &mut Lint, name: &'static str, hint: &'static str, got: u64| {
        l.note(
            name,
            hint,
            (got != tick).then(|| format!("answered tick {got} at tick {tick}")),
        );
    };
    at(l, "state_hash: valid, current tick", H_HASH, h.tick);
    let mut dump = None;
    if hello.capabilities.contains(&Capability::StateDump) {
        let d: StateDumpResponse = get(
            l,
            a,
            "state_dump: valid, current tick",
            H_DUMP,
            Op::StateDump,
        )?;
        at(l, "state_dump: valid, current tick", H_DUMP, d.tick);
        dump = Some(d.dump);
    }
    if observe {
        let rate = f64::from(hello.tick_rate);
        for mode in [Mode::Blind, Mode::Assisted] {
            if !hello.capabilities.contains(&mode.capability()) {
                continue;
            }
            let p: Perception = get(
                l,
                a,
                "perceive: valid in every declared mode",
                H_PERCEIVE,
                Op::Perceive { mode },
            )?;
            at(
                l,
                "perceive: valid in every declared mode",
                H_PERCEIVE,
                p.tick,
            );
            let ms = tick as f64 * 1000.0 / rate;
            let bad = (p.mode != mode)
                .then(|| format!("asked for {mode:?}, answered {:?}", p.mode))
                .or_else(|| {
                    ((p.t_ms - ms).abs() > 1.0).then(|| {
                        format!("t_ms is {} at tick {tick}, expected about {ms:.1}", p.t_ms)
                    })
                });
            l.note("perceive: valid in every declared mode", H_PERCEIVE, bad);
            for line in p.lines.iter().flatten() {
                if let Some(rule) = &line.rule
                    && let Some(want) = crate::facts::near_miss(rule)
                {
                    let w = format!(
                        "line rule {rule:?} looks like a tag but is not exactly {want:?}, so the line is not filtered"
                    );
                    if !l.warnings.contains(&w) {
                        l.warnings.push(w);
                    }
                }
            }
            let agree = crate::provenance::text_mismatch(&p)
                .then(|| format!("text at tick {tick} is not the join of lines with \"\\n\""));
            l.note(
                "perceive: text is the join of lines (when lines are given)",
                H_PERCEIVE,
                agree,
            );
        }
        if hello.capabilities.contains(&Capability::Layout) {
            let y: LayoutResponse = get(l, a, "layout: valid", H_LAYOUT, Op::Layout)?;
            at(l, "layout: valid", H_LAYOUT, y.tick);
        }
        let again: StateHashResponse = get(
            l,
            a,
            "state_hash: valid, current tick",
            H_HASH,
            Op::StateHash,
        )?;
        let pure = (again.hash != h.hash).then(|| {
            format!(
                "state_hash changed at tick {tick} after perceive/layout/state_dump: {} -> {}",
                h.hash, again.hash
            )
        });
        l.note("observation is pure", H_PURE, pure);
    }
    snaps.push(Snap {
        tick,
        hash: h.hash,
        dump,
    });
    Some(())
}

// ---------------------------------------------------------------- `lint --probes`

/// How long one probe request may take before the adapter is killed and the check fails.
const PROBE_LIMIT: Duration = Duration::from_secs(30);
/// The longest step gets what the daemon gives a call by default.
const BIG_STEP_LIMIT: Duration = Duration::from_secs(crate::settings::DEFAULT_STEP_DEADLINE_SECS);

/// Run `f`, killing the watched adapter's process group if it takes longer than `limit`. An adapter that closes its
/// pipe but stays alive is bounded by `Adapter::reap` instead.
fn timed<T>(w: &Watch, limit: Duration, f: impl FnOnce() -> Result<T>) -> Result<T> {
    w.arm(limit)?;
    let r = f();
    if w.disarm() {
        bail!(
            "timeout: no answer within {} s, adapter killed",
            limit.as_secs()
        );
    }
    r
}

/// A fresh adapter after `hello` and `reset` (starts[0], seed 0, merged settings).
struct Probe {
    a: Adapter,
    w: Arc<Watch>,
    hello: Hello,
    reset: Op,
}

impl Probe {
    fn open(game: &Game, w: &Arc<Watch>) -> Result<Probe> {
        let mut a = Adapter::spawn_raw(&game.cfg.adapter, &game.live_workdir())?;
        a.watch(w.clone());
        let v = timed(w, PROBE_LIMIT, || a.raw(Op::Hello)).context("hello")?;
        let hello: Hello =
            serde_json::from_value(v).context("invalid hello (plain lint names every field)")?;
        validate_hello(&hello)?;
        let settings = crate::run::merge_settings(&hello, &game.cfg.settings)?;
        let reset = Op::Reset {
            seed: 0,
            start: hello.starts[0].clone(),
            settings,
        };
        let mut p = Probe {
            a,
            w: w.clone(),
            hello,
            reset,
        };
        let r = p.call(PROBE_LIMIT, p.reset.clone()).context("reset")?;
        p.check_reset(r)?;
        Ok(p)
    }

    fn call<T: DeserializeOwned>(&mut self, limit: Duration, op: Op) -> Result<T> {
        let v = timed(&self.w, limit, || self.a.raw(op))?;
        let (t, problems) = parse_all::<T>(&v);
        t.with_context(|| format!("invalid payload: {}", problems.join("; ")))
    }

    fn check_reset(&self, r: ResetResponse) -> Result<()> {
        ensure!(r.tick == 0, "reset answered tick {}, expected 0", r.tick);
        check_events(&self.hello, &r.events, 0, 0)
    }

    /// A step that must succeed.
    fn step(&mut self, limit: Duration, buttons: &[String], frames: u32, from: u64) -> Result<()> {
        let what = || format!("step of {frames} frames from tick {from}");
        let r: StepResponse = self
            .call(
                limit,
                Op::Step {
                    buttons: buttons.to_vec(),
                    frames,
                },
            )
            .with_context(what)?;
        let end = from + u64::from(frames);
        ensure!(
            r.tick == end,
            "{} answered tick {}, expected {end}",
            what(),
            r.tick
        );
        check_events(&self.hello, &r.events, from + 1, end).with_context(what)
    }

    /// `state_hash`, which must answer for `tick`.
    fn hash(&mut self, tick: u64) -> Result<String> {
        let h: StateHashResponse = self
            .call(PROBE_LIMIT, Op::StateHash)
            .with_context(|| format!("state_hash at tick {tick}"))?;
        ensure!(
            h.tick == tick,
            "state_hash answered tick {}, expected {tick}",
            h.tick
        );
        Ok(h.hash)
    }

    /// `quit` must answer `{}` (or `[]`, the same empty value in the protocol) and exit with status 0.
    fn quit(self) -> Result<()> {
        let Probe { a, w, .. } = self;
        let (ok, status) = timed(&w, PROBE_LIMIT, || a.quit_status())?;
        let empty = ok.as_object().is_some_and(|o| o.is_empty())
            || ok.as_array().is_some_and(|o| o.is_empty());
        ensure!(empty, "quit answered {ok}, expected {{}}");
        ensure!(
            status.success(),
            "adapter exited with {status} after quit, expected status 0"
        );
        Ok(())
    }
}

fn probe_zero_step(game: &Game, w: &Arc<Watch>) -> Result<()> {
    let mut p = Probe::open(game, w)?;
    p.step(PROBE_LIMIT, &[], 10, 0)?;
    let before = p.hash(10)?;
    // buttons held, so an adapter that records input without advancing shows it in the hash
    let buttons = p.hello.buttons.clone();
    match p.call::<StepResponse>(PROBE_LIMIT, Op::Step { buttons, frames: 0 }) {
        Ok(r) => {
            ensure!(
                r.tick == 10,
                "step with frames 0 answered ok with tick {}, expected 10 (unchanged)",
                r.tick
            );
            ensure!(
                r.events.is_empty(),
                "step with frames 0 answered ok with {} events",
                r.events.len()
            );
        }
        Err(e) if e.is::<Refused>() => {}
        Err(e) => return Err(e.context("step with frames 0")),
    }
    let after = p.hash(10).context("after step with frames 0")?;
    ensure!(
        after == before,
        "step with frames 0 changed state_hash: {before} -> {after}"
    );
    Ok(())
}

fn probe_big_step(game: &Game, w: &Arc<Watch>) -> Result<()> {
    let mut p = Probe::open(game, w)?;
    let frames = u32::try_from(u64::from(p.hello.tick_rate) * MAX_COMMAND_SECS)
        .context("tick_rate is too large: the longest step does not fit `frames`")?;
    p.step(BIG_STEP_LIMIT, &[], frames, 0)?;
    p.hash(frames.into())?;
    Ok(())
}

fn probe_all_buttons(game: &Game, w: &Arc<Watch>) -> Result<()> {
    // (tick, hash) after the held step and after the released one
    let play = |split: bool| -> Result<Vec<(u64, String)>> {
        let mut p = Probe::open(game, w)?;
        let (mut tick, mut hashes) = (0, vec![]);
        for (buttons, frames) in [(p.hello.buttons.clone(), 30), (vec![], 10)] {
            let parts = if split {
                vec![frames / 2; 2]
            } else {
                vec![frames]
            };
            for f in parts {
                p.step(PROBE_LIMIT, &buttons, f, tick)?;
                tick += u64::from(f);
            }
            hashes.push((tick, p.hash(tick)?));
        }
        Ok(hashes)
    };
    let a = play(false)?;
    let b = play(true).context("second process (split steps)")?;
    for ((tick, x), (_, y)) in a.iter().zip(&b) {
        ensure!(
            x == y,
            "hashes differ between processes at tick {tick}: whole steps {x}, split steps {y}"
        );
    }
    Ok(())
}

fn probe_second_reset(game: &Game, w: &Arc<Watch>) -> Result<()> {
    let mut p = Probe::open(game, w)?;
    let first = p.hash(0)?;
    let buttons = p.hello.buttons.clone();
    p.step(PROBE_LIMIT, &buttons, 10, 0)?;
    let before = p.hash(10)?;
    match p.call::<ResetResponse>(PROBE_LIMIT, p.reset.clone()) {
        Ok(r) => {
            p.check_reset(r).context("second reset")?;
            let again = p.hash(0).context("after the second reset")?;
            ensure!(
                again == first,
                "second reset accepted, but tick 0 now hashes {again}, not {first}: state leaked"
            );
        }
        Err(e) if e.is::<Refused>() => {
            let after = p.hash(10).context("after the refused second reset")?;
            ensure!(
                after == before,
                "the refused second reset still changed state_hash: {before} -> {after}"
            );
        }
        Err(e) => return Err(e.context("second reset")),
    }
    Ok(())
}

fn probe_quit(game: &Game, w: &Arc<Watch>) -> Result<()> {
    // one request is in flight at a time, so "mid-step" means: with the buttons never released
    let held = || -> Result<(Probe, Vec<String>)> {
        let mut p = Probe::open(game, w)?;
        let buttons = p.hello.buttons.clone();
        p.step(PROBE_LIMIT, &buttons, 5, 0)?;
        Ok((p, buttons))
    };
    held()?.0.quit().context("quit with buttons held")?;
    let (mut p, buttons) = held()?;
    // how frames 0 is answered is the zero-length probe's business; here only the quit after it counts
    let step = p
        .call::<StepResponse>(PROBE_LIMIT, Op::Step { buttons, frames: 0 })
        .err();
    p.quit().with_context(|| match step {
        Some(e) => format!("quit after a step with frames 0 ({e:#})"),
        None => "quit after a step with frames 0 (which was accepted)".into(),
    })
}

type ProbeFn = fn(&Game, &Arc<Watch>) -> Result<()>;

const PROBES: [(&str, &str, ProbeFn); 5] = [
    (
        "probe zero-length step: refused or a no-op",
        "answer `frames` < 1 with bad_request; watch for do-while loops and unsigned `frames - 1`",
        probe_zero_step,
    ),
    (
        "probe largest step: the longest play command in one request",
        "one step may carry as many frames as the longest play command: check counters, buffers and per-frame growth",
        probe_big_step,
    ),
    (
        "probe all buttons: held together then released, split-invariant",
        "accept every declared button at once; keep held-last-tick input in the state, across steps",
        probe_all_buttons,
    ),
    (
        "probe second reset: refused or a fresh start",
        "refuse a second reset, or rebuild every piece of state in it (RNG, held buttons, caches)",
        probe_second_reset,
    ),
    (
        "probe quit mid-step: exit 0 with buttons held and after a refused step",
        H_QUIT,
        probe_quit,
    ),
];

/// Run the edge-case probes on the game in `dir`; true if any failed.
pub fn probes(dir: &Path) -> Result<bool> {
    let game = Game::load(dir)?;
    // The watch kills a process group, so each adapter gets its own (which also takes a wrapper script's children).
    // ponytail: a Ctrl-C therefore does not reach the adapter; it still sees EOF on stdin
    crate::adapter::set_own_process_group(true);
    let w = Watch::spawn();
    let mut l = Lint::default();
    for (name, hint, probe) in PROBES {
        l.note(name, hint, probe(&game, &w).err().map(|e| format!("{e:#}")));
    }
    Ok(l.print())
}
