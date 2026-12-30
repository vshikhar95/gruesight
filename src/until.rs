use crate::player_text;
use crate::protocol::Event;
use anyhow::{Context, Result};
use serde_json::Value;

#[derive(Debug, Clone)]
pub(crate) struct Until {
    pub raw: String,
    pub kind: String,
    pub cond: Option<(String, String)>,
    pub mapped: Vec<String>,
}

impl Until {
    pub(crate) fn split(s: &str) -> Result<Until> {
        let (kind, cond) = match s.split_once('[') {
            None => (s, None),
            Some((k, rest)) => {
                let inner = rest
                    .strip_suffix(']')
                    .context(player_text::G_BAD_CONDITION)?;
                let (key, value) = inner
                    .split_once('=')
                    .filter(|(k, v)| !k.is_empty() && !v.is_empty())
                    .context(player_text::G_BAD_CONDITION)?;
                (k, Some((key.to_string(), value.to_string())))
            }
        };
        Ok(Until {
            raw: s.to_string(),
            kind: kind.to_string(),
            cond,
            mapped: vec![],
        })
    }

    pub fn matches(&self, e: &Event) -> bool {
        self.matches_data(&e.kind, &e.data)
    }

    pub(crate) fn matches_data(&self, kind: &str, data: &Value) -> bool {
        (kind == self.kind || self.mapped.iter().any(|m| m == kind)) && self.data_fits(data)
    }

    pub(crate) fn matches_row(&self, kind: &str, standard: Option<&str>, data: &Value) -> bool {
        (kind == self.kind || standard == Some(self.kind.as_str())) && self.data_fits(data)
    }

    fn data_fits(&self, data: &Value) -> bool {
        self.cond.as_ref().is_none_or(|(k, v)| {
            // `false`, `3` compare as JSON values, anything else as the string
            let want = serde_json::from_str::<Value>(v).ok();
            data.get(k)
                .is_some_and(|d| d.as_str() == Some(v.as_str()) || want.as_ref() == Some(d))
        })
    }
}
