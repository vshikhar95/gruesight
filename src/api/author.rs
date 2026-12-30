//! Who wrote a string the API returns. Model-written text (turns, tool calls, notes) goes out as `Untrusted`, labelled with its
//! author, to the owner and the operator alike. Reasoning is what the provider returned as text; what it withholds is never extracted.

use super::envelope::Untrusted;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const REASONING: &str = "reasoning is not stored";
pub const NO_REASONING: &str = "the provider returned no reasoning";

/// Who wrote a string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Author<'a> {
    /// A model, by the id the run records (`claude-haiku-5-5` or `anthropic/claude-haiku-5-5`).
    Model(&'a str),
    /// A human (a human run's input, the owner's note).
    Human,
    /// The launcher's argv (`session`, `autoplay` wall commands): written by a person or a script, not a model.
    Harness,
    /// Not recorded (old notes without `model`, commands of runs with no model on record).
    Unknown,
}

/// A string with its author: either the text, or why there is none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Authored {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<Untrusted>,
    /// The model, `human`, `harness`, or absent when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// True when the author is not recorded; the owner's viewer labels it "author unknown".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub author_unknown: bool,
    /// Why there is no text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_reason: Option<String>,
}

pub fn authored(author: Author, text: String) -> Authored {
    let author = match author {
        Author::Human => Some("human".into()),
        Author::Harness => Some("harness".into()),
        // a model id read from a file is not trusted to be an id: anything else is an unknown author
        Author::Model(m) => valid_model(m).then(|| m.into()),
        Author::Unknown => None,
    };
    Authored {
        text: Some(Untrusted(text)),
        author_unknown: author.is_none(),
        author,
        hidden_reason: None,
    }
}

/// `[A-Za-z0-9._:/@\[\]-]{1,128}`: the shapes model ids take (`anthropic/claude-haiku-5-5`, `kev:0.8b-mlx-bf16`).
pub fn valid_model(m: &str) -> bool {
    (1..=128).contains(&m.len())
        && m.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:/@[]-".contains(&b))
}

/// A string that was never stored: no text, and why.
pub fn not_stored(author: Option<String>, why: &str) -> Authored {
    Authored {
        text: None,
        author,
        author_unknown: false,
        hidden_reason: Some(why.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_goes_out_with_its_author() {
        let of = |a| {
            let x = authored(a, "t".into());
            assert!(x.text.is_some() && x.hidden_reason.is_none());
            (x.author, x.author_unknown)
        };
        assert_eq!(
            of(Author::Model("anthropic/claude-haiku-5-5")),
            (Some("anthropic/claude-haiku-5-5".into()), false)
        );
        assert_eq!(of(Author::Human), (Some("human".into()), false));
        assert_eq!(of(Author::Harness), (Some("harness".into()), false));
        assert_eq!(of(Author::Unknown), (None, true));
        assert_eq!(
            of(Author::Model("bad model\n")),
            (None, true),
            "an invalid id is an unknown author"
        );
    }
}
