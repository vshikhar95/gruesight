//! Null-effect counterfactual: replay a tick range with the recorded input and with no input,
//! and diff state hashes and events. Catches challenges whose outcome ignores the player.

use crate::config::Game;
use crate::project::Doc;
use crate::protocol::*;
use crate::run::Run;
use anyhow::{Result, bail};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Serialize)]
pub struct Outcome {
    pub from: u64,
    pub to: u64,
    pub challenge: Option<String>,
    /// Same state hash at `to` with no input.
    pub same_state: bool,
    /// Same game events in (from, to] with no input.
    pub same_events: bool,
    /// Same outcome with no input: the challenge's success/fail events, or for a bare range
    /// every standard event, in (from, to].
    pub same_outcome: bool,
    pub recorded: Vec<String>,
    pub without_input: Vec<String>,
}

impl Outcome {
    /// One line when the input made no difference, else None.
    pub fn verdict(&self) -> Option<String> {
        let what = self
            .challenge
            .as_ref()
            .map(|c| format!(" during {c}"))
            .unwrap_or_default();
        if self.same_state && self.same_events {
            Some(format!(
                "player input changed nothing{what} (ticks {}..{})",
                self.from, self.to
            ))
        } else if self.same_outcome {
            Some(format!(
                "player input changed no outcome{what} (ticks {}..{}): the same story/gameplay events happen with no input",
                self.from, self.to
            ))
        } else {
            None
        }
    }
}

/// Parse "A..B" into (A, B) with A < B.
pub fn parse_range(s: &str) -> Result<(u64, u64)> {
    let Some((a, b)) = s.split_once("..") else {
        bail!("tick range must look like 120..300, got {s:?}")
    };
    let (a, b): (u64, u64) = (a.trim().parse()?, b.trim().parse()?);
    if a >= b {
        bail!("tick range {s:?} is empty");
    }
    Ok((a, b))
}

/// Challenge brackets: each standard attempt to the next success or fail of that challenge.
pub fn challenge_ranges(doc: &Doc) -> Vec<(u64, u64, String)> {
    let mut out = vec![];
    for (i, b) in doc.beats.iter().enumerate() {
        let Some(StandardEvent::Attempt { challenge }) = &b.std else {
            continue;
        };
        let end = doc.beats[i + 1..].iter().find(|e| match &e.std {
            Some(StandardEvent::Success { challenge: c }) => c == challenge,
            Some(StandardEvent::Fail { challenge: c, .. }) => {
                c.as_ref().is_none_or(|c| c == challenge)
            }
            _ => false,
        });
        if let Some(e) = end.filter(|e| e.ev.tick > b.ev.tick) {
            out.push((b.ev.tick, e.ev.tick, challenge.clone()));
        }
    }
    out
}

pub fn run(
    dir: &Path,
    game: &Game,
    doc: &Doc,
    ranges: &[(u64, u64, Option<String>)],
) -> Result<Vec<Outcome>> {
    let mapped: BTreeMap<&str, StandardKind> = doc
        .header
        .event_kinds
        .iter()
        .filter_map(|k| k.standard.map(|s| (k.kind.as_str(), s)))
        .collect();
    // The outcome: for a challenge, its own success/fail events; for a bare range, every standard event.
    let outcome = |e: &Event, challenge: &Option<String>| -> bool {
        let Some(kind) = mapped.get(e.kind.as_str()) else {
            return false;
        };
        let Some(c) = challenge else { return true };
        match StandardEvent::parse(*kind, &e.data) {
            Ok(StandardEvent::Success { challenge: x }) => &x == c,
            Ok(StandardEvent::Fail { challenge: x, .. }) => x.as_ref().is_none_or(|x| x == c),
            _ => false,
        }
    };
    let canon = |evs: &[Event], keep: &dyn Fn(&Event) -> bool| -> Vec<String> {
        let mut v: Vec<String> = evs
            .iter()
            .filter(|e| keep(e))
            .map(|e| json!([e.tick, e.kind, e.data]).to_string())
            .collect();
        v.sort();
        v
    };
    let mut out = vec![];
    for (from, to, challenge) in ranges {
        let (mut rec, _, rec_events) = Run::replay_prefix(dir, game, *to, *from)?;
        let rec_hash = rec.state_hash()?.hash;
        let (mut null, hello, _) = Run::replay_prefix(dir, game, *from, *from)?;
        let mut null_events = vec![];
        let mut tick = *from;
        while tick < *to {
            let n = (*to - tick).min(u64::from(u32::MAX)) as u32;
            null_events.extend(null.step(&hello, &[], n, tick)?);
            tick += u64::from(n);
        }
        let null_hash = null.state_hash()?.hash;
        out.push(Outcome {
            from: *from,
            to: *to,
            challenge: challenge.clone(),
            same_state: rec_hash == null_hash,
            same_events: canon(&rec_events, &|_| true) == canon(&null_events, &|_| true),
            same_outcome: canon(&rec_events, &|e| outcome(e, challenge))
                == canon(&null_events, &|e| outcome(e, challenge)),
            recorded: canon(&rec_events, &|e| outcome(e, challenge)),
            without_input: canon(&null_events, &|e| outcome(e, challenge)),
        });
    }
    Ok(out)
}
