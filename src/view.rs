//! `gruesight view`: a static, self-contained HTML page for a run or a game, written into a cache folder
//! outside every repo. The data is the backend's own JSON (`api::*`), embedded in the page; `ui/view.js`
//! draws it with `textContent` only.
//!
//! # Current limitations
//! - Frames are copied only for groups whose backend row lists one; nothing is rendered.

use crate::api::{self, Ctx, Roots, ids::GameRef, runs, timeline};
use anyhow::{Context, Result, bail};
use base64::Engine;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};

const HTML: &str = include_str!("../ui/view.html");
const JS: &str = include_str!("../ui/view.js");
const CSS: &str = include_str!("../ui/view.css");

#[derive(clap::Args)]
pub struct Args {
    /// A run dir (has trace.jsonl) or a game dir (gruesight.toml).
    target: PathBuf,
    /// The game dir, when it is not one or two levels above the target.
    #[arg(long)]
    game: Option<PathBuf>,
    /// Output folder (default: $XDG_CACHE_HOME/gruesight/view/<target name>, else ~/.cache/...). Never a git tree.
    #[arg(long)]
    out: Option<PathBuf>,
    /// Print the path without opening the page.
    #[arg(long)]
    no_open: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Kind {
    Run,
    Game,
}

fn detect(dir: &Path) -> Result<Kind> {
    let has = |p: &str| dir.join(p).is_file();
    if has(crate::run::TRACE) {
        Ok(Kind::Run)
    } else if crate::config::has_config(dir) {
        Ok(Kind::Game)
    } else {
        bail!(
            "{} is not a run (trace.jsonl) or a game (gruesight.toml)",
            dir.display()
        )
    }
}

/// `gruesight.toml` in the target or up to four levels above it.
fn find_game(target: &Path) -> Option<PathBuf> {
    target
        .ancestors()
        .take(5)
        .find(|d| crate::config::has_config(d))
        .map(Path::to_path_buf)
}

fn cache_root() -> Result<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    Ok(match env("XDG_CACHE_HOME") {
        Some(c) => c,
        None => env("HOME")
            .context("no XDG_CACHE_HOME or HOME for the output folder; pass --out")?
            .join(".cache"),
    }
    .join("gruesight/view"))
}

/// The output folder must not be inside the target or any git work tree (nothing is ever written there).
fn check_out(out: &Path, target: &Path) -> Result<()> {
    if out.starts_with(target) {
        bail!("--out must not be inside the target");
    }
    if out.ancestors().any(crate::store::export::has_git_marker) {
        bail!("--out must not be inside a git work tree");
    }
    Ok(())
}

/// One JSON text safe inside `<script type="application/json">`: `<`, `>`, `&` and the JS line separators escaped.
fn embed(v: &Value) -> String {
    serde_json::to_string(v)
        .unwrap_or_default()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn csp(js: &str) -> String {
    let hash = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(js.as_bytes()));
    format!(
        "default-src 'none'; script-src 'sha256-{hash}'; style-src 'unsafe-inline'; img-src 'self'; base-uri 'none'"
    )
}

fn escape_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// One pass over the template's own `{{NAME}}` markers, so inserted text is never scanned again.
fn fill(t: &str, vals: &[(&str, &str)]) -> String {
    let (mut out, mut rest) = (String::new(), t);
    while let Some(i) = rest.find("{{") {
        let j = rest[i..].find("}}").map_or(rest.len(), |j| i + j);
        out.push_str(&rest[..i]);
        let key = &rest[(i + 2).min(j)..j];
        out.push_str(vals.iter().find(|(k, _)| *k == key).map_or("", |(_, v)| v));
        rest = &rest[(j + 2).min(rest.len())..];
    }
    out + rest
}

fn render(title: &str, data: &Value) -> String {
    fill(
        HTML,
        &[
            ("CSP", &csp(JS)),
            ("TITLE", &escape_text(title)),
            ("CSS", CSS),
            ("DATA", &embed(data)),
            ("JS", JS),
        ],
    )
}

fn footer() -> Value {
    json!({"generated_at": humantime::format_rfc3339_seconds(std::time::SystemTime::now()).to_string(), "core_sha": option_env!("GRUESIGHT_CORE_SHA").filter(|s| !s.is_empty())})
}

fn write(path: &Path, text: &str) -> Result<()> {
    std::fs::create_dir_all(path.parent().context("no parent")?)?;
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

fn run_data(ctx: &Ctx, id: &str) -> Result<(Value, Vec<String>)> {
    let show =
        runs::show(ctx, runs::ShowReq { run: id.into() }).map_err(|e| anyhow::anyhow!(e.text()))?;
    let page = timeline::run_page(ctx, id).map_err(|e| anyhow::anyhow!(e.text()))?;
    for w in page.timeline.store_warning.iter().chain(&page.replay_error) {
        eprintln!("warning: {id}: {w}");
    }
    let frames = page
        .groups
        .iter()
        .flat_map(|g| g.frames.iter().map(|f| f.path.clone()))
        .collect();
    let mut tl = serde_json::to_value(&page.timeline)?;
    tl.as_object_mut().map(|o| o.remove("groups")); // each group's summary is in `groups`
    let data = json!({"kind": "run", "show": show, "timeline": tl, "groups": page.groups, "replay_error": page.replay_error, "footer": footer()});
    Ok((data, frames))
}

/// Copy the frames a page shows next to it (only plain relative paths inside the run dir).
fn copy_frames(ctx: &Ctx, id: &str, frames: &[String], to: &Path) {
    let Ok(run) = ctx.roots.run(id) else { return };
    for f in frames.iter().filter(|f| {
        Path::new(f)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    }) {
        if let Ok(Some(src)) = run.file(f) {
            let dst = to.join(f);
            let _ = dst.parent().map(std::fs::create_dir_all);
            let _ = std::fs::copy(src, dst);
        }
    }
}

fn game_page(ctx: &Ctx, out: &Path, game: &GameRef) -> Result<()> {
    let (mut rows, mut cursor, mut skipped) = (vec![], None, 0);
    loop {
        let l = runs::list(
            ctx,
            runs::ListReq {
                game: game.id.clone(),
                filter: None,
                sort: None,
                cursor: cursor.take(),
                limit: Some(1000),
            },
        )
        .map_err(|e| anyhow::anyhow!(e.text()))?;
        rows.extend(l.runs);
        skipped = skipped.max(l.skipped); // every page reports the same total
        match l.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    let runs_rel = api::ids::rel(&game.dir, &game.runs_dir);
    let data = json!({"kind": "game", "game": game.id, "rows": rows, "skipped": skipped, "runs_rel": format!("{}/{runs_rel}", game.id), "generated": [], "root": "", "footer": footer()});
    write(&out.join("index.html"), &render(&game.id, &data))
}

fn open_page(a: &Args, index: &Path) {
    if !a.no_open {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let _ = std::process::Command::new(opener).arg(index).status();
    }
}

pub fn run(a: &Args) -> Result<()> {
    let target = a
        .target
        .canonicalize()
        .with_context(|| format!("no such folder {}", a.target.display()))?;
    let kind = detect(&target)?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .context("the target has no name")?
        .to_string();
    let out = match &a.out {
        Some(o) => std::path::absolute(o)?,
        None => cache_root()?.join(&name),
    };
    check_out(&out, &target)?;
    std::fs::create_dir_all(&out)?;
    let explicit = a
        .game
        .as_deref()
        .map(Path::canonicalize)
        .transpose()
        .context("--game: no such folder")?;
    let game_dir = explicit.or_else(|| find_game(&target));
    let games: Vec<PathBuf> = game_dir.iter().cloned().collect();
    let ctx = Ctx {
        roots: Roots::new(&games),
    };
    let err = |e: api::ApiError| anyhow::anyhow!(e.text());
    match kind {
        Kind::Run => {
            let game = game_dir
                .context("no gruesight.toml one or two levels above the run; pass --game <dir>")?;
            let id = format!(
                "{}/{name}",
                game.file_name()
                    .and_then(|n| n.to_str())
                    .context("the game dir has no name")?
            );
            let (mut data, frames) =
                run_data(&ctx, &id).map_err(|e| anyhow::anyhow!("{id}: {e:#}"))?;
            data["root"] = json!("");
            copy_frames(&ctx, &id, &frames, &out);
            write(&out.join("index.html"), &render(&id, &data))?;
        }
        Kind::Game => {
            let game = ctx.roots.game(&name).map_err(err)?;
            game_page(&ctx, &out, &game)?;
        }
    }
    let index = out.join("index.html");
    println!("{}", index.display());
    open_page(a, &index);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{Ev, fixtures, stored_run};

    /// The inline script's text and the hash the CSP names, recomputed.
    fn csp_and_script(html: &str) -> (String, String) {
        let script = html
            .split("<script>")
            .nth(1)
            .unwrap()
            .split("</script>")
            .next()
            .unwrap();
        let meta = html
            .split("Content-Security-Policy\" content=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        (meta.to_string(), script.to_string())
    }

    fn page_of(ctx: &Ctx, id: &str) -> (String, Value) {
        let (data, _) = run_data(ctx, id).unwrap();
        (render(id, &data), data)
    }

    #[test]
    fn page_is_safe_for_hostile_text() {
        let evil = "</script><img src=x onerror=alert(1)>\u{2028}";
        let (ctx, _db) = stored_run(
            "view-safe",
            &[Ev::Step(
                evil,
                4,
                "obs </script><img src=x onerror=alert(1)>\u{2029}",
            )],
        );
        let (html, data) = page_of(&ctx, "view-safe/r1");
        assert!(
            data["groups"][0]["summary"]["command"]["text"]
                .as_str()
                .is_some_and(|t| t.contains("onerror")),
            "the hostile text is in the data"
        );
        for bad in ["</script><img", "<img", "\u{2028}", "\u{2029}"] {
            assert!(!html.contains(bad), "raw {bad:?} in the page");
        }
        let (csp, script) = csp_and_script(&html);
        let want =
            base64::engine::general_purpose::STANDARD.encode(Sha256::digest(script.as_bytes()));
        assert!(
            csp.contains(&format!("script-src 'sha256-{want}'"))
                && csp.contains("default-src 'none'")
                && csp.contains("base-uri 'none'"),
            "{csp}"
        );
        assert_eq!(script, JS, "the hashed script is the shipped file");
        assert!(
            !html.contains("/Users/") && !html.contains(&std::env::var("HOME").unwrap()),
            "a home path in the page"
        );
        assert!(
            html.matches("</script>").count() == 2 && !html.contains("{{"),
            "only the data and the code script; every marker filled"
        );
        for bad in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "fetch(",
            "XMLHttpRequest",
            "eval(",
        ] {
            assert!(!JS.contains(bad), "{bad} in view.js");
        }
    }

    #[test]
    fn embed_escapes_script_breakers() {
        let s = embed(&json!({"a": "<!-- </script> & \u{2028}\u{2029} >"}));
        assert!(!s.contains(['<', '>', '&', '\u{2028}', '\u{2029}']), "{s}");
        assert_eq!(
            serde_json::from_str::<Value>(&s).unwrap()["a"],
            "<!-- </script> & \u{2028}\u{2029} >"
        );
    }

    #[test]
    fn detects_the_target_kind() {
        let f = fixtures();
        assert_eq!(
            detect(&f.join("mari0/runs/probe-ckB-p01")).unwrap(),
            Kind::Run
        );
        assert_eq!(detect(&f.join("mari0")).unwrap(), Kind::Game);
        let tmp = tempfile::tempdir().unwrap();
        assert!(detect(tmp.path()).is_err());
    }

    #[test]
    fn refuses_an_output_inside_the_target_or_a_git_tree() {
        let t = Path::new("/x/run");
        assert!(check_out(&t.join("view"), t).is_err());
        assert!(
            check_out(
                Path::new(env!("CARGO_MANIFEST_DIR")),
                Path::new("/elsewhere")
            )
            .is_err(),
            "this repo is a git tree"
        );
        assert!(check_out(&std::env::temp_dir().join("pt-view-ok"), t).is_ok());
        let sandbox = tempfile::tempdir().unwrap();
        std::fs::create_dir(sandbox.path().join(".git")).unwrap();
        assert!(check_out(&sandbox.path().join("out"), t).is_ok());
    }
}
