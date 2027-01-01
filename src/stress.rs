//! `gruesight lint --stress`: three fresh processes run the same seeded random input. P1 steps
//! plainly, P2 splits every step into random sub-steps, P3 observes (`perceive`, `layout`) before
//! every step. Hashes are compared at every P1 step boundary; the first divergence is reported.

use crate::adapter::Adapter;
use crate::config::Game;
use crate::dump::first_difference;
use crate::protocol::*;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::Path;

/// splitmix64: tiny, seeded, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// In `0..n` (n > 0); modulo bias is irrelevant here.
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const NAMES: [&str; 3] = [
    "P1 (plain steps)",
    "P2 (split steps)",
    "P3 (perceive/layout before every step)",
];
const HINT: &str = "P1 vs P3 only: perceive/layout changes later simulation (observation must be pure, e.g. a camera updated by drawing). \
P1 vs P2 only: a step is not split-invariant. All three differ: nondeterminism across processes (addresses, pids, clocks, unseeded RNG, unordered iteration). \
state_dump shows the differing top-level keys";

type Inputs = Vec<(Vec<String>, u32)>;

fn last_inputs(recent: &Inputs) -> String {
    let list: Vec<String> = recent.iter().map(|(b, f)| format!("{b:?} x{f}")).collect();
    format!("\nlast inputs (oldest first): {}", list.join(", "))
}

/// Names of the top-level keys whose values differ, or the first differing line if not JSON objects.
fn dump_diff(a: &str, b: &str) -> String {
    if let (Ok(Value::Object(x)), Ok(Value::Object(y))) =
        (serde_json::from_str(a), serde_json::from_str(b))
    {
        let mut keys: Vec<&String> = x
            .keys()
            .chain(y.keys())
            .filter(|k| x.get(*k) != y.get(*k))
            .collect();
        keys.sort();
        keys.dedup();
        return format!("differing top-level state_dump keys: {keys:?}");
    }
    first_difference(a, b).unwrap_or_else(|| "state_dumps are equal".into())
}

fn diverged(ps: &mut [Adapter], h: &[String], tick: u64, dumps: bool) -> String {
    let mut m = format!("first divergence at tick {tick}:");
    for (i, hash) in h.iter().enumerate() {
        m += &format!("\n  {} {hash}", NAMES[i]);
    }
    let (kind, others): (&str, Vec<usize>) = if h[0] == h[1] {
        (
            "only P3 differs: perceive/layout changed later simulation (observation is impure)",
            vec![2],
        )
    } else if h[0] == h[2] {
        ("only P2 differs: a step is not split-invariant", vec![1])
    } else if h[1] == h[2] {
        ("only P1 differs from P2 and P3", vec![1])
    } else {
        (
            "all three processes differ: nondeterminism across processes",
            vec![1, 2],
        )
    };
    m += &format!("\n{kind}");
    if dumps {
        let d: Vec<Result<String>> = ps
            .iter_mut()
            .map(|a| a.state_dump().map(|d| d.dump))
            .collect();
        for o in others {
            match (&d[0], &d[o]) {
                (Ok(x), Ok(y)) => m += &format!("\nP1 vs P{}: {}", o + 1, dump_diff(x, y)),
                (Err(e), _) | (_, Err(e)) => m += &format!("\n(state_dump failed: {e:#})"),
            }
        }
    }
    m
}

/// Stress `dir` for `ticks` ticks; true if anything failed.
pub fn run(dir: &Path, ticks: u64, seed: u32) -> Result<bool> {
    if ticks == 0 {
        bail!("--ticks 0 compares nothing; pass a positive number of ticks");
    }
    let game = Game::load(dir)?;
    let workdir = game.live_workdir();
    let t0 = std::time::Instant::now();
    let mut ps = vec![];
    let mut hello = None;
    for _ in 0..3 {
        let (a, h) = Adapter::spawn(&game.cfg.adapter, &workdir)?;
        hello = Some(h);
        ps.push(a);
    }
    let hello = hello.expect("three spawns");
    let Some(start) = hello.starts.first() else {
        bail!("hello.starts is empty")
    };
    let settings = crate::run::merge_settings(&hello, &game.cfg.settings)?;
    for a in &mut ps {
        a.reset(seed, start, &settings)?;
    }
    let modes: Vec<Mode> = [Mode::Blind, Mode::Assisted]
        .into_iter()
        .filter(|m| hello.capabilities.contains(&m.capability()))
        .collect();
    let layout = hello.capabilities.contains(&Capability::Layout);
    let dumps = hello.capabilities.contains(&Capability::StateDump);
    let mut rng = Rng(u64::from(seed) ^ 0xA076_1D64_78BD_642F);
    let mut recent: Inputs = vec![];
    let (mut tick, mut steps) = (0u64, 0u64);
    let mut failure = None;
    while tick < ticks {
        let buttons: Vec<String> = hello
            .buttons
            .iter()
            .filter(|_| rng.below(2) == 0)
            .cloned()
            .collect();
        let frames = (1 + rng.below(8) as u32).min((ticks - tick) as u32);
        recent.push((buttons.clone(), frames));
        if recent.len() > 5 {
            recent.remove(0);
        }
        let end = tick + u64::from(frames);
        let res = (|| -> Result<Vec<String>> {
            ps[0]
                .step(&hello, &buttons, frames, tick)
                .context(NAMES[0])?;
            let mut at = tick;
            while at < end {
                let n = 1 + rng.below(end - at) as u32;
                ps[1].step(&hello, &buttons, n, at).context(NAMES[1])?;
                at += u64::from(n);
            }
            for m in &modes {
                ps[2].perceive(*m).context(NAMES[2])?;
            }
            if layout {
                ps[2].layout().context(NAMES[2])?;
            }
            ps[2]
                .step(&hello, &buttons, frames, tick)
                .context(NAMES[2])?;
            let mut hashes = vec![];
            for (i, a) in ps.iter_mut().enumerate() {
                let h = a.state_hash().context(NAMES[i])?;
                if h.tick != end {
                    bail!(
                        "{} answered state_hash tick {} at tick {end}",
                        NAMES[i],
                        h.tick
                    );
                }
                hashes.push(h.hash);
            }
            Ok(hashes)
        })();
        tick = end;
        steps += 1;
        match res {
            Err(e) => {
                failure = Some(format!(
                    "error at tick {tick}: {e:#}{}",
                    last_inputs(&recent)
                ))
            }
            Ok(h) if h[0] != h[1] || h[0] != h[2] => {
                failure = Some(diverged(&mut ps, &h, tick, dumps) + &last_inputs(&recent))
            }
            Ok(_) => {}
        }
        if failure.is_some() {
            break;
        }
    }
    for a in ps {
        let _ = a.quit();
    }
    let secs = t0.elapsed().as_secs_f64();
    match &failure {
        None => println!(
            "✓ stress: {tick} ticks ({steps} steps), 3 processes agree at every step boundary [{secs:.1}s]"
        ),
        Some(f) => {
            println!("✗ stress: processes diverged after {steps} steps [{secs:.1}s]");
            for l in f.lines() {
                println!("    {l}");
            }
            println!("    hint: {HINT}");
        }
    }
    println!("1 check, {} failed", u32::from(failure.is_some()));
    Ok(failure.is_some())
}
