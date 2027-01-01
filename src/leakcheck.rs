//! `gruesight leak-check <run>`: did a disguised run show
//! the player a real name? Counts only, never the text around a hit. Exit 1 on any hit.
//!
//! Scanned: `<run>/private/view.log` (everything the core showed, after mapping) and any `--also` file (the relay
//! stub, argv logs: `view.log` sees only core output). Looked for: every `from` of the run's lexicon (token
//! match, as the mapper matches), every `forbid` and the hello game id (raw, case-insensitive substrings), and
//! the game directory's name (same).

use crate::config::Game;
use crate::lexicon::{self, Lexicon};
use anyhow::{Context, Result, bail};
use serde_json::json;
use std::path::PathBuf;

#[derive(clap::Args)]
pub struct Args {
    /// The run directory.
    run: PathBuf,
    /// Also scan these files (the session's PATH stub, argv logs).
    #[arg(long, num_args = 1..)]
    also: Vec<PathBuf>,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    game: Option<PathBuf>,
}

struct Hit {
    kind: &'static str,
    term: String,
    count: usize,
}

fn substring_count(text: &str, needle: &str) -> usize {
    text.to_lowercase().matches(needle).count()
}

fn scan(lex: &Lexicon, text: &str, raw: &[(&'static str, String)]) -> Vec<Hit> {
    let mut hits: Vec<Hit> = lex
        .count_froms(text)
        .into_iter()
        .map(|(term, count)| Hit {
            kind: "from",
            term,
            count,
        })
        .collect();
    hits.extend(raw.iter().map(|(kind, term)| Hit {
        kind,
        term: term.clone(),
        count: substring_count(text, term),
    }));
    hits
}

pub fn run(a: &Args) -> Result<()> {
    let header = crate::settings::header_of(&a.run)
        .with_context(|| format!("{}: not a run", a.run.display()))?;
    let Some(lex) = lexicon::of_run(&a.run, &header)? else {
        bail!("this run has no lexicon: nothing was disguised")
    };
    // raw substrings: forbid, the hello game id, the game directory's name
    let mut raw: Vec<(&'static str, String)> =
        lex.forbid.iter().map(|f| ("forbid", f.clone())).collect();
    raw.push(("game_id", header.game.to_lowercase()));
    match Game::for_run_live(&a.run, a.game.as_deref()) {
        Ok(g) => {
            if let Some(n) = g.dir.file_name() {
                raw.push(("game_dir", n.to_string_lossy().to_lowercase()));
            }
        }
        Err(_) => eprintln!(
            "note: the game directory was not found, so its name was not checked (pass --game)"
        ),
    }
    let mut seen = std::collections::HashSet::new();
    raw.retain(|(_, t)| seen.insert(t.clone())); // the same word under two names counts once
    let mut sources: Vec<(String, Vec<Hit>)> = vec![];
    let log = a.run.join("private").join(lexicon::VIEW_LOG);
    let shown = std::fs::read(&log)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    sources.push(("view.log".into(), scan(&lex, &shown, &raw)));
    for f in &a.also {
        let text = std::fs::read(f).with_context(|| format!("reading --also {}", f.display()))?;
        sources.push((
            f.display().to_string(),
            scan(&lex, &String::from_utf8_lossy(&text), &raw),
        ));
    }
    let total: usize = sources.iter().flat_map(|(_, h)| h).map(|h| h.count).sum();
    if a.json {
        let s: Vec<_> = sources.iter().map(|(n, h)| json!({"source": n, "terms": h.iter().map(|h| json!({"kind": h.kind, "term": h.term, "count": h.count})).collect::<Vec<_>>()})).collect();
        println!(
            "{}",
            json!({"hits": total, "clean": total == 0, "view_log_bytes": shown.len(), "sources": s})
        );
    } else {
        println!(
            "leak-check: {} ({} bytes shown)",
            if total == 0 {
                "clean".to_string()
            } else {
                format!("{total} hits")
            },
            shown.len()
        );
        for (n, hits) in &sources {
            for h in hits.iter().filter(|h| h.count > 0) {
                println!("{n}: {} {:?} x{}", h.kind, h.term, h.count);
            }
        }
    }
    if total > 0 {
        std::process::exit(1);
    }
    Ok(())
}
