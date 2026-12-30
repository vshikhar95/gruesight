//! Provenance helpers: the strict (agent-facing) view, text/lines agreement, and the authored share.

use crate::facts::View;
use crate::protocol::*;
use serde_json::{Value, json};

pub const NO_PROVENANCE_NOTE: &str =
    "note: this adapter declares no provenance; --strict cannot filter its text";
pub const FOOTNOTE: &str = "† authored by the adapter, not read from the game";

pub fn joined(lines: &[Line]) -> String {
    lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// `lines` present but `text` is not their join.
pub fn text_mismatch(p: &Perception) -> bool {
    p.lines.as_ref().is_some_and(|l| joined(l) != p.text)
}

/// The source of `field`: the per-field override, else the whole-thing source.
fn field_source(whole: Option<Source>, sources: &Option<Sources>, field: &str) -> Option<Source> {
    sources
        .as_ref()
        .and_then(|m| m.get(field).copied())
        .or(whole)
}

pub fn entity_source(e: &Entity, field: &str) -> Option<Source> {
    field_source(e.source, &e.sources, field)
}

/// Whether a `name`-like field is authored (for projections).
pub fn authored_name(e: &Entity) -> bool {
    entity_source(e, "name") == Some(Source::Authored)
}

/// An event with any authored data field (projections mark lines built from it).
pub fn event_authored(sources: &Option<Sources>) -> bool {
    sources
        .as_ref()
        .is_some_and(|m| m.values().any(|s| *s == Source::Authored))
}

/// What the agent sees under `--strict`: authored lines, entity fields and ui fields removed.
pub fn strict(p: &Perception) -> Perception {
    let mut out = p.clone();
    if let Some(lines) = &mut out.lines {
        lines.retain(|l| l.source != Some(Source::Authored));
        out.text = joined(lines);
    }
    out.entities = p.entities.iter().filter_map(strict_entity).collect();
    let auth = |f: &str| field_source(None, &p.ui.sources, f) == Some(Source::Authored);
    let ui = &mut out.ui;
    if auth("objective") {
        ui.objective = None;
    }
    if auth("prompts") {
        ui.prompts.clear();
    }
    if auth("dialogue") {
        ui.dialogue = None;
    }
    if auth("choices") {
        ui.choices.clear();
    }
    if auth("card") {
        ui.card = None;
    }
    if auth("objective_target") {
        ui.objective_target = None;
    }
    out
}

fn strict_entity(e: &Entity) -> Option<Entity> {
    if e.source == Some(Source::Authored) && e.sources.is_none() {
        return None; // wholly authored: not in the game
    }
    let auth = |f: &str| entity_source(e, f) == Some(Source::Authored);
    let (name, screen, facing, state, active) = (
        auth("name"),
        auth("screen"),
        auth("facing"),
        auth("state"),
        auth("story_active"),
    );
    let mut e = e.clone();
    // ponytail: only optional fields can be nulled; an authored id/kind/world/drawn/scale stays.
    if name {
        e.name = None;
    }
    if screen {
        e.screen = None;
    }
    if facing {
        e.facing = None;
    }
    if state {
        e.state = None;
    }
    if active {
        e.story_active = None;
    }
    Some(e)
}

/// What the agent sees of a perception: told lines hidden unless the told channel is on, then the strict
/// filter (authored lines, fields). EXPERIENCE lines are added separately (`with_experience`).
pub fn seen(p: &Perception, v: &View) -> Perception {
    let mut out = p.clone();
    if !v.told_lines()
        && let Some(lines) = &mut out.lines
        && lines.iter().any(crate::facts::line_is_told)
    {
        lines.retain(|l| !crate::facts::line_is_told(l));
        out.text = joined(lines);
    }
    if v.strict && out.lines.is_some() {
        strict(&out)
    } else {
        out
    }
}

/// `p` with the EXPERIENCE lines appended: derived lines tagged `experience-text/0`, `text` recomputed.
/// A perception without `lines` just gets the text appended.
pub fn with_experience(mut p: Perception, exp: &[String]) -> Perception {
    if exp.is_empty() {
        return p;
    }
    match &mut p.lines {
        Some(lines) => {
            lines.extend(exp.iter().map(|t| Line {
                source: Some(Source::Derived),
                text: t.clone(),
                rule: Some(crate::experience::RULE.into()),
            }));
            p.text = joined(lines);
        }
        None => p.text = format!("{}\n{}", p.text, exp.join("\n")),
    }
    p
}

/// The perception text as the agent reads it: told and strict filtering, the no-provenance note, then the EXPERIENCE lines.
pub fn view_text(p: &Perception, v: &View, exp: &[String]) -> String {
    let base = if v.strict && p.lines.is_none() {
        format!("{}\n{NO_PROVENANCE_NOTE}", p.text)
    } else {
        seen(p, v).text
    };
    if exp.is_empty() {
        base
    } else {
        format!("{base}\n{}", exp.join("\n"))
    }
}

/// Event data without its authored fields.
pub fn strict_data(data: &Value, sources: &Option<Sources>) -> Value {
    let (Value::Object(o), Some(m)) = (data, sources) else {
        return data.clone();
    };
    Value::Object(
        o.iter()
            .filter(|(k, _)| m.get(*k) != Some(&Source::Authored))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    )
}

/// Counts by source: game, derived, authored, unspecified.
#[derive(Default, Clone, Copy)]
pub struct Counts(pub [u64; 4]);

impl Counts {
    pub fn add(&mut self, s: Option<Source>) {
        self.0[match s {
            Some(Source::Game) => 0,
            Some(Source::Derived) => 1,
            Some(Source::Authored) => 2,
            None => 3,
        }] += 1;
    }

    pub fn total(&self) -> u64 {
        self.0.iter().sum()
    }

    pub fn json(&self) -> Value {
        json!({"game": self.0[0], "derived": self.0[1], "authored": self.0[2], "unspecified": self.0[3]})
    }
}

/// Lines and entity fields counted by source over perceptions (a perception without `lines`
/// counts each text line as unspecified).
pub fn share<'a>(ps: impl Iterator<Item = &'a Perception>) -> (Counts, Counts) {
    let (mut lines, mut fields) = (Counts::default(), Counts::default());
    for p in ps {
        match &p.lines {
            Some(ls) => ls.iter().for_each(|l| lines.add(l.source)),
            None => p.text.lines().for_each(|_| lines.add(None)),
        }
        for e in &p.entities {
            let present = [
                ("kind", true),
                ("name", e.name.is_some()),
                ("world", true),
                ("screen", e.screen.is_some()),
                ("facing", e.facing.is_some()),
                ("state", e.state.is_some()),
                ("story_active", e.story_active.is_some()),
            ];
            present
                .iter()
                .filter(|(_, p)| *p)
                .for_each(|(f, _)| fields.add(entity_source(e, f)));
        }
    }
    (lines, fields)
}

/// The `provenance` object of checks.json.
pub fn summary(lines: &Counts, fields: &Counts) -> Value {
    let total = lines.total() + fields.total();
    let authored = (lines.0[2] + fields.0[2]) as f64;
    json!({"lines": lines.json(), "entity_fields": fields.json(), "authored_share": if total == 0 { 0.0 } else { authored / total as f64 }})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(s: Option<Source>, t: &str) -> Line {
        Line {
            source: s,
            text: t.into(),
            rule: None,
        }
    }

    fn perception(lines: Option<Vec<Line>>) -> Perception {
        serde_json::from_value(json!({"tick": 0, "t_ms": 0.0, "mode": "blind", "text": lines.as_ref().map_or("a\nb".to_string(), |l| joined(l))}))
            .map(|mut p: Perception| {
                p.lines = lines;
                p
            })
            .unwrap()
    }

    #[test]
    fn strict_drops_authored_lines() {
        let p = perception(Some(vec![
            line(Some(Source::Game), "a"),
            line(Some(Source::Authored), "hint"),
            line(None, "b"),
        ]));
        let (strict_v, open) = (View::open(true), View::open(false));
        assert_eq!(view_text(&p, &strict_v, &[]), "a\nb");
        assert_eq!(view_text(&p, &open, &[]), "a\nhint\nb");
        assert_eq!(
            view_text(&p, &open, &["EXPERIENCE x".into()]),
            "a\nhint\nb\nEXPERIENCE x"
        );
        assert!(!text_mismatch(&p));
        let mut bad = p.clone();
        bad.text = "other".into();
        assert!(text_mismatch(&bad));
        let plain = perception(None);
        assert_eq!(
            view_text(&plain, &strict_v, &[]),
            format!("a\nb\n{NO_PROVENANCE_NOTE}")
        );
        let (l, _) = share([&p].into_iter());
        assert_eq!(l.0, [1, 0, 1, 1]);
    }
}
