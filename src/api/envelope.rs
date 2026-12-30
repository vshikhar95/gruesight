//! The output contract (backend.md §5): the envelope, the error codes and their three-line text form
//! (agent-ux.md §4.3), untrusted strings, and opaque cursors.

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;

pub const SCHEMA: &str = "playtrace.api/0";

/// Error codes (backend.md §5.2). Stable: the text of `message` may change, the code may not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    Usage,
    NotFound,
    AmbiguousId,
    NotInRole,
    NeedsOwner,
    PathOutsideRoot,
    ConfigInvalid,
    CapRequired,
    CapMismatch,
    PolicyForbidsStore,
    Busy,
    RunLive,
    NoRenderer,
    ReplayFailed,
    Internal,
}

impl Code {
    pub fn name(self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_else(|| "internal".into())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApiError {
    pub code: Code,
    /// Carries no absolute paths.
    pub message: String,
    pub fix: String,
}

impl ApiError {
    pub fn new(code: Code, message: impl Into<String>, fix: impl Into<String>) -> ApiError {
        ApiError {
            code,
            message: message.into(),
            fix: fix.into(),
        }
    }
    pub fn usage(message: impl Into<String>, fix: impl Into<String>) -> ApiError {
        ApiError::new(Code::Usage, message, fix)
    }
    pub fn not_found(message: impl Into<String>, fix: impl Into<String>) -> ApiError {
        ApiError::new(Code::NotFound, message, fix)
    }
    /// A bug or an unreadable file. Paths are stripped from the chain (§5.2: "the message carries no paths").
    pub fn internal(e: impl std::fmt::Display) -> ApiError {
        ApiError::new(
            Code::Internal,
            strip_paths(&e.to_string()),
            "report this as a playtrace bug",
        )
    }
    /// The three-line text form (agent-ux.md §4.3). Reads and refused actions change nothing.
    pub fn text(&self) -> String {
        format!(
            "error[{}]: {}\nnothing changed\nfix: {}",
            self.code.name(),
            self.message,
            self.fix
        )
    }
}

/// Every response, ok or not.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Envelope {
    pub schema: String,
    pub name: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ApiError>,
    #[serde(default)]
    pub next_cursor: Option<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

impl Envelope {
    pub fn of(name: &str, r: Result<Value, ApiError>) -> Envelope {
        let mut e = Envelope {
            schema: SCHEMA.into(),
            name: name.into(),
            ok: r.is_ok(),
            data: None,
            error: None,
            next_cursor: None,
            warnings: vec![],
        };
        match r {
            Ok(data) => {
                // Paged and warning-bearing responses carry these in `data`; the envelope mirrors them.
                e.next_cursor = data
                    .get("next_cursor")
                    .and_then(Value::as_str)
                    .map(String::from);
                if let Some(w) = data.get("warnings").and_then(Value::as_array) {
                    e.warnings = w
                        .iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect();
                }
                e.data = Some(data);
            }
            Err(err) => e.error = Some(err),
        }
        e
    }
    #[allow(dead_code)] // ponytail: the `api` CLI (B5) prints these
    /// 0 ok; 2 for an error the caller can fix; 1 for internal errors (§5.1).
    pub fn exit_code(&self) -> i32 {
        match &self.error {
            None => 0,
            Some(e) if e.code == Code::Internal => 1,
            Some(_) => 2,
        }
    }
    #[allow(dead_code)] // ponytail: the `api` CLI (B5) prints these
    /// The JSON form for success, three lines for errors.
    pub fn text(&self) -> String {
        match &self.error {
            Some(e) => e.text(),
            None => serde_json::to_string_pretty(self).unwrap_or_default(),
        }
    }
}

/// Agent-, LLM-, game- or human-written text (§5.4). Serializes as a plain string; the schema says untrusted,
/// which drives the operator's wrapping (§7.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Untrusted(pub String);

impl JsonSchema for Untrusted {
    fn schema_name() -> Cow<'static, str> {
        "Untrusted".into()
    }
    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "string", "x-playtrace-untrusted": true})
    }
}

impl From<String> for Untrusted {
    fn from(s: String) -> Untrusted {
        Untrusted(s)
    }
}
impl From<&str> for Untrusted {
    fn from(s: &str) -> Untrusted {
        Untrusted(s.into())
    }
}

/// Untrusted JSON (event `data`): every string inside it is untrusted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UntrustedJson(pub Value);

impl JsonSchema for UntrustedJson {
    fn schema_name() -> Cow<'static, str> {
        "UntrustedJson".into()
    }
    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({"x-playtrace-untrusted": true})
    }
}

/// Opaque cursor: hex of a JSON key (§5.5). Hex, not base64, because no base64 crate is a dependency.
pub fn encode_cursor(key: &Value) -> String {
    key.to_string()
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn decode_cursor(c: &str) -> Result<Value, ApiError> {
    let stale = || {
        ApiError::usage(
            "the cursor is not one this listing gave",
            "restart the listing without a cursor",
        )
    };
    if !c.len().is_multiple_of(2) || c.len() > 8192 {
        return Err(stale());
    }
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let bytes: Option<Vec<u8>> = c
        .as_bytes()
        .chunks(2)
        .map(|p| Some(hex(p[0])? << 4 | hex(p[1])?))
        .collect();
    serde_json::from_slice(&bytes.ok_or_else(stale)?).map_err(|_| stale())
}

/// One page of `items`, which are already in listing order. The cursor holds the key of the last item returned;
/// keys must be unique (ties broken by id, §5.5). A key that is no longer in the listing is a stale cursor.
pub fn page<T>(
    items: Vec<T>,
    cursor: Option<&str>,
    limit: usize,
    key: impl Fn(&T) -> Value,
) -> Result<(Vec<T>, Option<String>), ApiError> {
    let start = match cursor {
        None => 0,
        Some(c) => {
            let k = decode_cursor(c)?;
            1 + items.iter().position(|t| key(t) == k).ok_or_else(|| {
                ApiError::usage(
                    "the cursor is stale: the listing changed",
                    "restart the listing without a cursor",
                )
            })?
        }
    };
    let total = items.len();
    let rows: Vec<T> = items.into_iter().skip(start).take(limit).collect();
    let next = (start + rows.len() < total)
        .then(|| rows.last().map(|t| encode_cursor(&key(t))))
        .flatten();
    Ok((rows, next))
}

/// `limit` checked against a default and a maximum (the numbers are guesses, §3.1).
pub fn limit(asked: Option<usize>, default: usize, max: usize) -> Result<usize, ApiError> {
    match asked {
        None => Ok(default),
        Some(0) => Err(ApiError::usage(
            "limit must be at least 1",
            format!("pass a limit from 1 to {max}"),
        )),
        Some(n) if n > max => Err(ApiError::usage(
            format!("limit {n} is over the maximum {max}"),
            format!("pass a limit from 1 to {max}"),
        )),
        Some(n) => Ok(n),
    }
}

/// Replace every absolute or home path in free text (an error chain, an argv string) by `…/<basename>`.
/// Responses carry no absolute or home paths (§2, §7.3).
pub fn strip_paths(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(['/', '~']) {
        let (before, at) = rest.split_at(i);
        out.push_str(before);
        let prev = out.chars().last();
        let starts_path = prev.is_none_or(|c| c.is_whitespace() || "=\"'(:,[".contains(c))
            && (at.starts_with('/') || at.starts_with("~/"));
        if !starts_path {
            let c = at.chars().next().unwrap();
            out.push(c);
            rest = &at[c.len_utf8()..];
            continue;
        }
        let end = at
            .find(|c: char| c.is_whitespace() || "\"',;)]".contains(c))
            .unwrap_or(at.len());
        let path = at[..end].trim_end_matches(['.', ':']);
        let base = path.rsplit('/').find(|p| !p.is_empty()).unwrap_or("");
        out.push_str("…/");
        out.push_str(base);
        rest = &at[path.len()..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn three_line_error() {
        let e = ApiError::new(
            Code::NotFound,
            "no run sdlpop/x",
            "list runs with runs.list",
        );
        assert_eq!(
            e.text(),
            "error[not_found]: no run sdlpop/x\nnothing changed\nfix: list runs with runs.list"
        );
        assert_eq!(Envelope::of("run.show", Err(e)).exit_code(), 2);
        assert_eq!(
            Envelope::of("run.show", Err(ApiError::internal("boom"))).exit_code(),
            1
        );
        assert_eq!(Envelope::of("run.show", Ok(json!({}))).exit_code(), 0);
    }

    #[test]
    fn cursor_round_trip_and_stale() {
        let items: Vec<u32> = (0..5).collect();
        let (p1, c) = page(items.clone(), None, 2, |i| json!(i)).unwrap();
        assert_eq!(p1, vec![0, 1]);
        let (p2, c) = page(items.clone(), c.as_deref(), 2, |i| json!(i)).unwrap();
        assert_eq!(p2, vec![2, 3]);
        let (p3, c) = page(items.clone(), c.as_deref(), 2, |i| json!(i)).unwrap();
        assert_eq!((p3, c), (vec![4], None));
        assert_eq!(
            page(
                items.clone(),
                Some(&encode_cursor(&json!(9))),
                2,
                |i| json!(i)
            )
            .unwrap_err()
            .code,
            Code::Usage
        );
        for bad in ["zz", "aéb", "+f+f", "7"] {
            assert_eq!(
                page(items.clone(), Some(bad), 2, |i| json!(i))
                    .unwrap_err()
                    .code,
                Code::Usage,
                "{bad:?}"
            );
        }
    }

    #[test]
    fn paths_are_stripped() {
        let s = "/Users/owner/dev/playtrace/target/release/playtrace act --notes=both --notebook /private/tmp/x/xn-s2.jsonl ~/dev/mari0/runs/R hold right 30; a/b stays";
        assert_eq!(
            strip_paths(s),
            "…/playtrace act --notes=both --notebook …/xn-s2.jsonl …/R hold right 30; a/b stays"
        );
        assert_eq!(
            strip_paths("--notebook=/a/b/c.jsonl x"),
            "--notebook=…/c.jsonl x"
        );
        assert_eq!(
            strip_paths("reading \"/etc/passwd\": denied"),
            "reading \"…/passwd\": denied"
        );
    }
}
