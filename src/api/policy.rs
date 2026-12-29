//! The data-policy gate (backend.md §5.3, core §1.8). Called once per model-written string, keyed to the model
//! that wrote it. The owner's answer of 2026-11-28 applies: the operator may read visible model-written text
//! (turns, tool calls, notes) where that model's policy allows `view`, exactly like the owner's viewer. Hidden
//! reasoning is never returned: no field of any response carries it.

use super::envelope::Untrusted;
use super::ids::{Role, RunRef};
use crate::protocol::Header;
use crate::settings::{CONFIG_COPY, DataPolicy, config_sha, parse_config};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const REASONING: &str = "reasoning not returned by provider";

/// Who wrote a string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Author<'a> {
    /// A model, as the data-policy key (`claude-haiku-5-5` or `anthropic/claude-haiku-5-5`).
    Model(&'a str),
    /// A human (a human run's input, the owner's note). Not model output: the policy doesn't apply (core §1.10).
    Human,
    /// The launcher's argv (`session`, `autoplay` wall commands): written by a person or a script, not a model.
    Harness,
    /// Not recorded (old notes without `model`, commands of runs with no model on record).
    Unknown,
}

/// A run's recorded data policy: `[data_policy]` of the run's `config.toml`, whose hash the header records.
#[derive(Debug, Clone, Default)]
pub struct Policy {
    table: Option<BTreeMap<String, DataPolicy>>,
    /// sha256 of the table's JSON form; `None` for legacy runs.
    pub sha256: Option<String>,
    /// Why there is no table, or why the recorded one was not used.
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PolicyInfo {
    /// `config` (read from the run's config.toml) or `default` (none recorded; core §1.8 defaults).
    pub source: String,
    pub sha256: Option<String>,
    pub note: Option<String>,
}

impl Policy {
    /// The run's policy. Legacy runs (no `config` in the header) get core §1.8's defaults: visible text may be
    /// viewed. A config whose copy is missing, unparseable or doesn't match the header's hash is treated as
    /// forbidding view for every model (fail closed).
    pub fn of(run: &RunRef, h: &Header) -> Policy {
        let Some(c) = &h.config else {
            return Policy { table: None, sha256: None, note: Some("run has no data policy (recorded before policies existed); core defaults apply".into()) };
        };
        let broken = |why: &str| Policy { table: Some(BTreeMap::new()), sha256: None, note: Some(format!("{why}; text hidden")) };
        let raw = match run.read(CONFIG_COPY) {
            Ok(Some(t)) => t,
            _ => return broken("the run records a config but config.toml is missing"),
        };
        let Ok(cfg) = parse_config(raw.as_bytes(), CONFIG_COPY) else { return broken("the run's config.toml does not parse") };
        if config_sha(&cfg).ok().as_deref() != Some(c.sha256.as_str()) {
            return broken("the run's config.toml does not match the header's hash");
        }
        let json = serde_json::to_vec(&cfg.data_policy).unwrap_or_default();
        let table: BTreeMap<String, DataPolicy> = cfg.data_policy;
        if table.is_empty() {
            return Policy { table: None, sha256: Some(crate::notebook::sha_hex(&json)), note: Some("config has no [data_policy]; core defaults apply".into()) };
        }
        Policy { table: Some(table), sha256: Some(crate::notebook::sha_hex(&json)), note: None }
    }

    /// A recorded policy that couldn't be read: every model's text hidden.
    pub fn broken() -> Policy {
        Policy { table: Some(BTreeMap::new()), sha256: None, note: Some("the run's policy could not be read; text hidden".into()) }
    }

    pub fn info(&self) -> PolicyInfo {
        PolicyInfo { source: if self.table.is_some() { "config" } else { "default" }.into(), sha256: self.sha256.clone(), note: self.note.clone() }
    }

    /// `view` for a model. A legacy run (no table) gets core §1.8's defaults (`view = true`). With a recorded table the entry
    /// that covers the model decides (`settings::policy_entry`); a model the table does not list, or lists under a drifted id such
    /// as a date suffix, is hidden: a `view = false` key must not stop applying because the id changed.
    pub fn allows_view(&self, model: &str) -> bool {
        let Some(t) = &self.table else { return true };
        // no hash: a broken recorded config
        self.sha256.is_some() && crate::settings::policy_entry(t, model).is_some_and(|p| p.view)
    }
}

/// A model-written string after the gate: either the text, or why it is hidden.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Gated {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<Untrusted>,
    /// The model, `human`, or absent when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// True when the author is not recorded; the owner's viewer labels it "author unknown".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub author_unknown: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_reason: Option<String>,
}

/// The gate. Owner and operator get the same rule for known authors (owner answer 1); an unknown author is
/// shown to the owner, labelled, and hidden from the operator, because nothing proves its model allows view.
pub fn gate(role: Role, author: Author, policy: &Policy, text: String) -> Gated {
    // A model id read from a file is not trusted to be an id: anything else is an unknown author.
    let author = match author {
        Author::Model(m) if !valid_model(m) => Author::Unknown,
        a => a,
    };
    let shown = |author: Option<String>, unknown: bool| Gated { text: Some(Untrusted(text.clone())), author, author_unknown: unknown, hidden_reason: None };
    match author {
        Author::Human => shown(Some("human".into()), false),
        Author::Harness => shown(Some("harness".into()), false),
        Author::Model(m) if policy.allows_view(m) => shown(Some(m.into()), false),
        Author::Model(m) => Gated { text: None, author: Some(m.into()), author_unknown: false, hidden_reason: Some(format!("data policy for {m} doesn't allow view")) },
        Author::Unknown if role == Role::Owner => shown(None, true),
        Author::Unknown => Gated { text: None, author: None, author_unknown: true, hidden_reason: Some("operator: the author model is not recorded, so its policy can't be checked".into()) },
    }
}

/// The gate for text whose writer run, and so its recorded policy, is unknown (notebook notes, which don't
/// record their run yet; core §2.4). The owner gets core §1.8's defaults; the operator gets a model's text only
/// once a recorded policy can be checked, so it fails closed.
pub fn gate_unrecorded(role: Role, author: Author, text: String) -> Gated {
    match (role, author) {
        // `by: human` on a note is self-declared (`note --by human`), so it proves nothing either.
        (Role::Operator, Author::Model(m)) => Gated { text: None, author: Some(m.into()), author_unknown: false, hidden_reason: Some("operator: the note's writer run isn't recorded, so its data policy can't be checked".into()) },
        (Role::Operator, Author::Human | Author::Unknown | Author::Harness) => Gated { text: None, author: None, author_unknown: true, hidden_reason: Some("operator: the note's writer isn't recorded by the harness, so its data policy can't be checked".into()) },
        (role, author) => gate(role, author, &Policy::default(), text),
    }
}

/// `[A-Za-z0-9._:/@\[\]-]{1,128}`: the shapes model ids take (`anthropic/claude-haiku-5-5`, `kev:0.8b-mlx-bf16`).
pub fn valid_model(m: &str) -> bool {
    (1..=128).contains(&m.len()) && m.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:/@[]-".contains(&b))
}

/// A string that was never stored: hidden with a reason, whatever the role.
pub fn not_stored(author: Option<String>, why: &str) -> Gated {
    Gated { text: None, author, author_unknown: false, hidden_reason: Some(why.into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(pairs: &[(&str, bool)]) -> Policy {
        let t = pairs.iter().map(|(k, v)| (k.to_string(), DataPolicy { view: *v, store: true, train: false })).collect();
        Policy { table: Some(t), sha256: Some("x".into()), note: None }
    }

    #[test]
    fn gate_rules() {
        let legacy = Policy::default();
        let p = with(&[("anthropic/claude-haiku-5-5", true), ("local/secret-model", false)]);
        for role in [Role::Owner, Role::Operator] {
            assert!(gate(role, Author::Model("claude-haiku-5-5"), &p, "t".into()).text.is_some());
            assert!(gate(role, Author::Model("anthropic/claude-haiku-5-5"), &p, "t".into()).text.is_some());
            let hidden = gate(role, Author::Model("secret-model"), &p, "t".into());
            assert_eq!((hidden.text, hidden.hidden_reason.as_deref()), (None, Some("data policy for secret-model doesn't allow view")));
            assert!(gate(role, Author::Model("unlisted"), &p, "t".into()).text.is_none(), "unlisted in a recorded table: hidden");
            assert!(gate(role, Author::Model("secret-model-20261101"), &p, "t".into()).text.is_none(), "id drift doesn't lift view=false");
            assert!(gate(role, Author::Model("Claude-Haiku-5-5"), &p, "t".into()).text.is_some(), "case-insensitive");
            assert!(gate(Role::Owner, Author::Model("bad model\n"), &p, "t".into()).author_unknown, "an invalid id is an unknown author");
            assert!(gate(role, Author::Model("m"), &legacy, "t".into()).text.is_some(), "legacy runs: core defaults");
            assert!(gate(role, Author::Human, &p, "t".into()).text.is_some());
        }
        assert!(gate(Role::Owner, Author::Unknown, &p, "t".into()).author_unknown);
        assert!(gate(Role::Owner, Author::Unknown, &p, "t".into()).text.is_some());
        assert!(gate(Role::Operator, Author::Unknown, &p, "t".into()).text.is_none());
        let clash = with(&[("a/m", true), ("b/m", false), ("c/n", true)]);
        assert!(!clash.allows_view("m"), "conflicting provider-less matches: the most restrictive wins");
        assert!(clash.allows_view("a/m"), "an exact key wins");
        assert!(!clash.allows_view("z/m"));
        assert!(clash.allows_view("n"));
        let broken = Policy { table: Some(BTreeMap::new()), sha256: None, note: None };
        assert!(gate(Role::Owner, Author::Model("m"), &broken, "t".into()).text.is_none(), "a broken recorded config fails closed");
    }
}
