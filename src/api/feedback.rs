//! `feedback.list` (backend.md §3.7, hux §3.4a): a human run's feedback answers, as recorded. Open to the owner
//! and the operator only; player and writer roles are not roles of the api at all (`Role::resolve`), so
//! "feedback is told" holds by construction.

use super::Ctx;
use super::envelope::ApiError;
use super::rules::{self, Feedback};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListReq {
    /// `game/run`.
    pub run: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct List {
    pub run: String,
    pub count: usize,
    /// In file order (`feedback.jsonl`, then `private/feedback.jsonl`); ids are the full `game/run/fb-<x>`. Empty for a
    /// run without feedback. SPEC GAP: no `group` field, as nothing groups feedback yet.
    pub feedback: Vec<Feedback>,
}

pub fn list(ctx: &Ctx, req: ListReq) -> Result<List, ApiError> {
    let run = ctx.roots.run(&req.run)?;
    let feedback = rules::feedback(&run)?;
    Ok(List {
        run: run.id(),
        count: feedback.len(),
        feedback,
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{fixtures, ok};
    use super::super::{Role, call};
    use serde_json::{Value, json};

    fn list_of(role: Role, run: &str) -> Value {
        ok(role, "feedback.list", json!({"run": run}))
    }

    #[test]
    fn second_try_has_four_lines() {
        let id = "sdlpop/20261128T104424Z-s3039323710";
        for role in [Role::Owner, Role::Operator] {
            let d = list_of(role, id);
            assert_eq!(
                (d["run"].as_str().unwrap(), d["count"].as_u64().unwrap()),
                (id, 4)
            );
            let f = d["feedback"].as_array().unwrap();
            assert_eq!(
                f.iter()
                    .map(|x| x["tick"].as_u64().unwrap())
                    .collect::<Vec<_>>(),
                vec![3323, 3333, 3333, 3333]
            );
            assert!(f[0]["question"].is_null());
            assert_eq!(f[1]["question"], "What was hardest, and where?");
            // The id is content-based: fb- and the first 8 hex of sha256 of "{tick}|{time}|{text}", stable and unique.
            let want = |x: &Value| {
                format!(
                    "{id}/fb-{}",
                    &crate::notebook::sha_hex(
                        format!(
                            "{}|{}|{}",
                            x["tick"],
                            x["time"].as_str().unwrap_or(""),
                            x["text"].as_str().unwrap()
                        )
                        .as_bytes()
                    )[..8]
                )
            };
            assert!(
                f.iter()
                    .all(|x| x["format"] == "recorder" && x["by"] == "human")
            );
            assert!(!d.to_string().contains("/Users/"));
            // raw text is exactly the file's
            let file = std::fs::read_to_string(
                fixtures().join("sdlpop/runs/20261128T104424Z-s3039323710/feedback.jsonl"),
            )
            .unwrap();
            for (x, l) in f.iter().zip(file.lines()) {
                let v: Value = serde_json::from_str(l).unwrap();
                assert_eq!(x["id"], want(&v));
                assert_eq!(x["raw"], v["text"]);
                assert_eq!(x["created"], v["time"]);
            }
        }
    }

    #[test]
    fn spec_lines_fold_corrections_onto_the_first_line_of_an_id() {
        let fb = r#"{"id":"7","by":"human","tick":5,"raw":"first words","created":"2026-11-28T10:00:00Z"}
{"id":"fb-9","tick":6,"raw":"other"}
{"id":"7","corrected":{"a":1}}
{"id":"7","corrected":{"a":2},"structured":{"model":"claude-haiku-5-5","x":1}}
{"id":"f-3","tick":7,"raw":"third"}
"#;
        let ctx = super::super::tests::scratch_run("fb-fold", &[("feedback.jsonl", fb)]);
        let d = call(&ctx, "feedback.list", json!({"run": "fb-fold/r1"}))
            .data
            .unwrap();
        let ids: Vec<&str> = d["feedback"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            (d["count"].clone(), ids),
            (
                json!(3),
                vec!["fb-fold/r1/fb-7", "fb-fold/r1/fb-9", "fb-fold/r1/f-3"]
            )
        );
        let f = &d["feedback"][0];
        assert_eq!(
            (f["raw"].as_str(), f["corrected"].clone()),
            (Some("first words"), json!({"a": 2})),
            "the last correction wins, raw never changes"
        );
        assert!(f["structured"].is_object());
        assert_eq!(f["format"], "spec");
    }

    #[test]
    fn first_try_has_one_line_and_runs_without_feedback_are_empty() {
        let d = list_of(Role::Owner, "sdlpop/20261128T103725Z-s2169277936");
        assert_eq!(d["count"], 1);
        assert_eq!(d["feedback"][0]["tick"], 81);
        assert_eq!(
            d["feedback"][0]["raw"],
            "I don't know the controls lol. I think i forgot to read. need to retry"
        );
        let d = list_of(Role::Owner, "sdlpop/20261124T213548Z-s0");
        assert_eq!(
            (d["count"].clone(), d["feedback"].clone()),
            (json!(0), json!([]))
        );
    }

    #[test]
    fn players_never_get_feedback() {
        // A player (or writer) can't even name a role of the api, whatever it passes.
        for (flag, env) in [
            (Some("owner"), Some("player")),
            (Some("player"), None),
            (Some("owner"), Some("writer")),
        ] {
            assert_eq!(
                Role::resolve(flag, env).unwrap_err().code.name(),
                "not_in_role"
            );
        }
        let e = call(
            &super::super::tests::ctx(Role::Owner),
            "feedback.list",
            json!({"run": "nope"}),
        );
        assert_eq!(e.error.unwrap().code.name(), "usage");
        let e = call(
            &super::super::tests::ctx(Role::Owner),
            "feedback.list",
            json!({"run": "sdlpop/nope"}),
        );
        assert_eq!(e.error.unwrap().code.name(), "not_found");
    }
}
