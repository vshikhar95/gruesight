//! Explaining a hash mismatch: replay twice in fresh processes and compare their state dumps.

use crate::adapter::Adapter;
use crate::config::Game;
use crate::protocol::*;
use crate::run::read_jsonl;
use anyhow::{Context, Result, bail};
use std::path::Path;

/// What two fresh replays to `tick` say about the recorded run.
pub struct Verdict {
    /// The two replays produced identical dumps.
    pub agree: bool,
    pub text: String,
}

/// Replay `dir` in two fresh processes to `tick` and compare their dumps (`last_ok`: also show
/// what changed since that tick). `None` when the adapter has no `state_dump` capability.
pub fn compare(
    dir: &Path,
    game: &Game,
    tick: u64,
    last_ok: Option<u64>,
) -> Result<Option<Verdict>> {
    let mut stops: Vec<u64> = last_ok.into_iter().filter(|s| *s < tick).collect();
    stops.push(tick);
    let Some(a) = dumps(dir, game, &stops)? else {
        return Ok(None);
    };
    let Some(b) = dumps(dir, game, &[tick])? else {
        return Ok(None);
    };
    let (at_tick, b) = (a.last().expect("a stop"), &b[0]);
    if at_tick != b {
        let diff = first_difference(at_tick, b).unwrap_or_default();
        let text = format!(
            "two fresh replays disagree at tick {tick}: adapter nondeterminism (e.g. iteration order over unordered tables, clocks, addresses).\n{diff}"
        );
        return Ok(Some(Verdict { agree: false, text }));
    }
    let mut text = format!(
        "two fresh replays agree with each other at tick {tick} ({} dump lines).",
        lines(at_tick).len()
    );
    if let [since, ..] = stops[..]
        && stops.len() > 1
    {
        let before = lines(&a[0]);
        let changed: Vec<String> = lines(at_tick)
            .into_iter()
            .filter(|l| !before.contains(l))
            .take(10)
            .collect();
        text += &format!(
            "\nlines changed since tick {since} (last match):\n  {}",
            changed.join("\n  ")
        );
    }
    Ok(Some(Verdict { agree: true, text }))
}

/// The explanation appended to a replay's hash-mismatch error.
pub fn diagnose(dir: &Path, game: &Game, tick: u64, last_ok: Option<u64>) -> Option<String> {
    match compare(dir, game, tick, last_ok) {
        Ok(Some(v)) if v.agree => Some(format!(
            "{}\nso the recorded hash differs from what this build replays: a different build, or a nondeterministic recording.",
            v.text
        )),
        Ok(Some(v)) => Some(v.text),
        Ok(None) => None,
        Err(e) => Some(format!("(could not diagnose with state_dump: {e:#})")),
    }
}

/// A fresh process replays the run's inputs and dumps its state at each of `stops` (ascending).
/// `None` if the adapter lacks the capability.
fn dumps(dir: &Path, game: &Game, stops: &[u64]) -> Result<Option<Vec<String>>> {
    let Some(TraceRecord::Header(header)) =
        read_jsonl::<TraceRecord>(&dir.join(crate::run::TRACE))?
            .into_iter()
            .next()
    else {
        bail!("{}: first line is not a header", dir.display());
    };
    let inputs: Vec<InputRecord> = read_jsonl(&dir.join("inputs.jsonl"))?;
    let (mut adapter, hello) = Adapter::spawn(&game.cfg.adapter, &game.workdir())?;
    if !hello.capabilities.contains(&Capability::StateDump) {
        return Ok(None);
    }
    adapter.reset(header.seed, &header.start, &header.settings)?;
    let mut out = vec![];
    let mut tick = 0u64;
    let mut runs = inputs.iter().map(|i| (&i.buttons, u64::from(i.frames)));
    let mut cur: Option<(&Vec<String>, u64)> = None;
    for &stop in stops {
        while tick < stop {
            let (buttons, left) = match cur.take().filter(|c| c.1 > 0).or_else(|| runs.next()) {
                Some(c) => c,
                None => bail!("inputs end at tick {tick}, before {stop}"),
            };
            let n = left.min(stop - tick);
            adapter.step(&hello, buttons, n as u32, tick)?;
            tick += n;
            cur = Some((buttons, left - n));
        }
        let d = adapter
            .state_dump()
            .with_context(|| format!("state_dump at tick {stop}"))?;
        if d.tick != stop {
            bail!("adapter dumped tick {}, expected {stop}", d.tick);
        }
        out.push(d.dump);
    }
    let _ = adapter.quit();
    Ok(Some(out))
}

/// Dump lines. One-line dumps are split at `, ` and `{`.
pub fn lines(dump: &str) -> Vec<String> {
    let text = if dump.contains('\n') {
        dump.to_string()
    } else {
        dump.replace(", ", ",\n").replace('{', "{\n")
    };
    text.lines().map(str::to_string).collect()
}

/// The first differing line of two dumps with two lines of context, or `None` if equal.
pub fn first_difference(a: &str, b: &str) -> Option<String> {
    let (la, lb) = (lines(a), lines(b));
    let i = (0..la.len().max(lb.len())).find(|&i| la.get(i) != lb.get(i))?;
    let mut out = format!("first difference at dump line {}:\n", i + 1);
    for l in &la[i.saturating_sub(2).min(la.len())..i.min(la.len())] {
        out += &format!("    {l}\n");
    }
    out += &format!(
        "  A {}\n  B {}\n",
        la.get(i).map_or("(dump ends)", |l| l),
        lb.get(i).map_or("(dump ends)", |l| l)
    );
    for l in la.iter().take(i + 3).skip(i + 1) {
        out += &format!("    {l}\n");
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_difference_has_context() {
        let a = "a=1\nb=2\nc=3\nd=4\ne=5\nf=6";
        let b = "a=1\nb=2\nc=3\nd=X\ne=5\nf=6";
        let d = first_difference(a, b).unwrap();
        assert!(
            d.contains("line 4")
                && d.contains("B d=X")
                && d.contains("A d=4")
                && d.contains("    b=2")
                && d.contains("    e=5"),
            "{d}"
        );
        assert_eq!(first_difference(a, a), None);
        assert!(
            first_difference("x=1, y=2", "x=1, y=3")
                .unwrap()
                .contains("B y=3")
        );
        assert!(
            first_difference("a=1", "a=1\nb=2")
                .unwrap()
                .contains("A (dump ends)")
        );
    }
}
