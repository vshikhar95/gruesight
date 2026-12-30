//! `kind` or `kind[key=value]`: a condition on the events a game reports. The player's `wait-until` and `tap --until`, a run's `goal` and `lose`
//! settings, `score --goal` and `play --stop-on` are all this one condition. Depends on nothing but the text table; `command` adds the parser that knows a game's kinds.

use crate::player_text;
use crate::protocol::Event;
use anyhow::{Context, Result};
use serde_json::Value;

/// The kind (a game kind or the standard kind it is mapped to) and optionally simple equality on one key of the event's data.
#[derive(Debug, Clone)]
pub(crate) struct Until {
    pub raw: String,
    pub kind: String,
    pub cond: Option<(String, String)>,
    /// Game kinds mapped onto `kind` when it is a standard kind.
    pub mapped: Vec<String>,
}

impl Until {
    /// `kind` or `kind[key=value]`, with the kind taken as written: not checked against a game, and no standard kind.
    pub(crate) fn split(s: &str) -> Result<Until> {
        let (kind, cond) = match s.split_once('[') {
            None => (s, None),
            Some((k, rest)) => {
                let inner = rest.strip_suffix(']').context(player_text::G_BAD_CONDITION)?;
                let (key, value) = inner.split_once('=').filter(|(k, v)| !k.is_empty() && !v.is_empty()).context(player_text::G_BAD_CONDITION)?;
                (k, Some((key.to_string(), value.to_string())))
            }
        };
        Ok(Until { raw: s.to_string(), kind: kind.to_string(), cond, mapped: vec![] })
    }

    pub fn matches(&self, e: &Event) -> bool {
        self.matches_data(&e.kind, &e.data)
    }

    /// `matches` over a stored row's kind and data (`score` reads the trace, not live events).
    pub(crate) fn matches_data(&self, kind: &str, data: &Value) -> bool {
        (kind == self.kind || self.mapped.iter().any(|m| m == kind)) && self.data_fits(data)
    }

    /// `matches` over an event row, which carries the standard kind its game kind is mapped to.
    pub(crate) fn matches_row(&self, kind: &str, standard: Option<&str>, data: &Value) -> bool {
        (kind == self.kind || standard == Some(self.kind.as_str())) && self.data_fits(data)
    }

    fn data_fits(&self, data: &Value) -> bool {
        self.cond.as_ref().is_none_or(|(k, v)| {
            // `false`, `3` compare as JSON values, anything else as the string
            let want = serde_json::from_str::<Value>(v).ok();
            data.get(k).is_some_and(|d| d.as_str() == Some(v.as_str()) || want.as_ref() == Some(d))
        })
    }
}
