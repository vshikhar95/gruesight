//! The lexicon: a disguise for what the player is shown. A plain word map
//! applied at the formatting points (never on a byte stream), plus path redaction for everything the player can
//! read. Replay, hashes, trace events, inputs, the adapter and the stored notebook never see it.
//!
//! The file (`--lexicon FILE`, copied into the run as `private/lexicon.toml`):
//! ```toml
//! forbid = ["sdlpop", "prince of persia"]    # raw, case-insensitive substrings (leak-check only)
//! [[map]]
//! from = "guard"
//! to = "sentry"
//! plural = "guards:sentries"
//! ```

use crate::protocol::{Header, Hello, StandardKind};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The run's copy of its lexicon file.
pub const FILE: &str = "private/lexicon.toml";
/// Everything the core showed the player under a lexicon (after mapping), under the run's `private/`.
pub const VIEW_LOG: &str = "view.log";
const PRIVATE: &str = "private";
/// The command words (`HELP`); a `from` or `to` equal to one is an error.
const COMMAND_WORDS: [&str; 10] = [
    "hold",
    "press",
    "tap",
    "wait",
    "wait-until",
    "look",
    "hash",
    "layout",
    "quit",
    "help",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default)]
    forbid: Vec<String>,
    #[serde(default)]
    map: Vec<RawEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    from: String,
    to: String,
    plural: Option<String>,
}

#[derive(Debug, Clone)]
struct Entry {
    /// `from`, lowercased, one letter run per element.
    toks: Vec<String>,
    /// `to`, lowercased; `recase` fits it to the matched text.
    to: String,
}

#[derive(Debug, Clone)]
pub struct Lexicon {
    entries: Vec<Entry>,
    /// First token of `from` to the entries starting with it, longest first.
    by_first: HashMap<String, Vec<usize>>,
    /// Raw substrings the leak check looks for (lowercased).
    pub forbid: Vec<String>,
    /// sha256 of the normalized map.
    pub sha: String,
}

fn norm_words(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

impl Lexicon {
    /// Parse and validate. `what` names the file in errors (never a path).
    pub fn parse(raw: &[u8], what: &str) -> Result<Lexicon> {
        let text = std::str::from_utf8(raw).with_context(|| format!("{what} is not UTF-8"))?;
        let file: RawFile = toml::from_str(text).with_context(|| format!("parsing {what}"))?;
        let mut pairs: Vec<(String, String)> = vec![];
        for (i, e) in file.map.iter().enumerate() {
            let n = i + 1;
            let mut add = |from: &str, to: &str| -> Result<()> {
                let (from, to) = (norm_words(from), norm_words(to));
                if from.is_empty() || to.is_empty() {
                    bail!("{what}: map entry {n}: `from` and `to` must not be empty");
                }
                if !from.chars().all(|c| c.is_alphabetic() || c == ' ') {
                    bail!(
                        "{what}: map entry {n}: from {from:?} must be words (letters and spaces): `_`, `#`, digits and punctuation are token boundaries"
                    );
                }
                if let Some(w) = [&from, &to].into_iter().find(|w| {
                    COMMAND_WORDS.contains(&w.as_str())
                        || StandardKind::ALL_NAMES.contains(&w.as_str())
                }) {
                    bail!("{what}: map entry {n}: {w:?} is a command word or an event kind");
                }
                if let Some((f, _)) = pairs.iter().find(|(f, _)| *f == from) {
                    bail!("{what}: map entry {n}: duplicate from {f:?}");
                }
                if let Some((_, t)) = pairs.iter().find(|(_, t)| *t == to) {
                    bail!("{what}: map entry {n}: duplicate to {t:?}");
                }
                pairs.push((from, to));
                Ok(())
            };
            add(&e.from, &e.to)?;
            if let Some(p) = &e.plural {
                let (pf, pt) = p.split_once(':').with_context(|| {
                    format!("{what}: map entry {n}: plural wants `from:to`, got {p:?}")
                })?;
                add(pf, pt)?;
            }
        }
        let forbid: Vec<String> = file
            .forbid
            .iter()
            .map(|f| f.trim().to_lowercase())
            .collect();
        if forbid.iter().any(String::is_empty) {
            bail!("{what}: an empty forbid entry would match everything");
        }
        pairs.sort();
        let sha = crate::notebook::sha_hex(&serde_json::to_vec(&pairs)?);
        let entries: Vec<Entry> = pairs
            .iter()
            .map(|(f, t)| Entry {
                toks: f.split(' ').map(String::from).collect(),
                to: t.clone(),
            })
            .collect();
        let mut by_first: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, e) in entries.iter().enumerate() {
            by_first.entry(e.toks[0].clone()).or_default().push(i);
        }
        for v in by_first.values_mut() {
            v.sort_by_key(|&i| {
                std::cmp::Reverse((
                    entries[i].toks.len(),
                    entries[i].toks.iter().map(String::len).sum::<usize>(),
                ))
            });
        }
        Ok(Lexicon {
            entries,
            by_first,
            forbid,
            sha,
        })
    }

    /// The names only the adapter's `hello` knows: a `from` or `to` equal to a button or a game event kind is an error.
    pub fn check_hello(&self, hello: &Hello) -> Result<()> {
        let names: Vec<String> = hello
            .buttons
            .iter()
            .cloned()
            .chain(hello.event_kinds.iter().map(|k| k.kind.clone()))
            .map(|n| n.to_lowercase())
            .collect();
        for e in &self.entries {
            for w in [e.toks.join(" "), e.to.clone()] {
                if names.contains(&w) {
                    bail!(
                        "lexicon: {w:?} is a button or an event kind of this game; the kind stays in event lines and `wait-until` takes it, so it cannot be renamed"
                    );
                }
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn froms(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.toks.join(" ")).collect()
    }

    fn scan(&self, s: &str, mut hit: impl FnMut(usize, usize, usize)) {
        let runs = runs(s);
        let mut i = 0;
        while i < runs.len() {
            let (a, b) = runs[i];
            let found = self.by_first.get(&s[a..b].to_lowercase()).and_then(|c| {
                c.iter()
                    .copied()
                    .find(|&e| self.matches_at(s, &runs, i, &self.entries[e]))
            });
            match found {
                Some(e) => {
                    let k = self.entries[e].toks.len();
                    hit(a, runs[i + k - 1].1, e);
                    i += k; // no rescanning: the next scan position is after the match
                }
                None => i += 1,
            }
        }
    }

    fn matches_at(&self, s: &str, runs: &[(usize, usize)], i: usize, e: &Entry) -> bool {
        e.toks.iter().enumerate().all(|(j, t)| {
            let Some(&(a, b)) = runs.get(i + j) else {
                return false;
            };
            s[a..b].to_lowercase() == *t
                && (j == 0 || {
                    let gap = &s[runs[i + j - 1].1..a];
                    !gap.is_empty() && gap.chars().all(char::is_whitespace)
                })
        })
    }

    /// The text as the player may read it.
    pub fn apply(&self, s: &str) -> String {
        let (mut out, mut cur) = (String::with_capacity(s.len()), 0);
        self.scan(s, |a, b, e| {
            out.push_str(&s[cur..a]);
            out.push_str(&recase(&s[a..b], &self.entries[e].to));
            cur = b;
        });
        out.push_str(&s[cur..]);
        out
    }

    /// String values mapped, keys and numbers never.
    pub fn apply_value(&self, v: &Value) -> Value {
        match v {
            Value::String(s) => Value::String(self.apply(s)),
            Value::Array(a) => Value::Array(a.iter().map(|x| self.apply_value(x)).collect()),
            Value::Object(o) => Value::Object(
                o.iter()
                    .map(|(k, x)| (k.clone(), self.apply_value(x)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    /// Per `from` phrase, how often it matches in `text` (token match, the same scan as `apply`).
    pub fn count_froms(&self, text: &str) -> Vec<(String, usize)> {
        let mut n = vec![0; self.entries.len()];
        self.scan(text, |_, _, e| n[e] += 1);
        self.entries
            .iter()
            .zip(n)
            .map(|(e, n)| (e.toks.join(" "), n))
            .collect()
    }
}

/// Letter runs: `_`, `#`, digits and punctuation are boundaries.
fn runs(s: &str) -> Vec<(usize, usize)> {
    let mut out = vec![];
    let mut start = None;
    for (i, c) in s.char_indices() {
        match (c.is_alphabetic(), start) {
            (true, None) => start = Some(i),
            (false, Some(a)) => {
                out.push((a, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(a) = start {
        out.push((a, s.len()));
    }
    out
}

/// Fit `to` to the matched text: all caps stays all caps, a capital first letter is kept, else lowercase.
fn recase(matched: &str, to: &str) -> String {
    let letters: Vec<char> = matched.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() > 1 && letters.iter().all(|c| c.is_uppercase()) {
        to.to_uppercase()
    } else if letters.first().is_some_and(|c| c.is_uppercase()) {
        let mut cs = to.chars();
        cs.next()
            .map(|f| f.to_uppercase().chain(cs).collect())
            .unwrap_or_default()
    } else {
        to.to_string()
    }
}

/// The run's lexicon, read back from its copy and checked against the header's sha.
pub fn of_run(dir: &Path, h: &Header) -> Result<Option<Lexicon>> {
    let Some(r) = &h.lexicon else { return Ok(None) };
    let raw = std::fs::read(dir.join(FILE))
        .with_context(|| format!("the run records a lexicon but {FILE} is missing"))?;
    let l = Lexicon::parse(&raw, FILE)?;
    if l.sha != r.sha256 {
        bail!("{FILE} does not match the sha256 recorded in the header");
    }
    Ok(Some(l))
}

/// A lexicon file as `--lexicon` and the run config name it, confined like the notebook.
pub struct Loaded {
    pub lexicon: Lexicon,
    pub raw: Vec<u8>,
}

pub fn load(path: &Path, runs_dir: &Path, what: &str) -> Result<Loaded> {
    let p = crate::settings::confine(path, &[runs_dir], what)?;
    let raw = std::fs::read(&p).with_context(|| format!("reading {what} {}", path.display()))?;
    let file = p
        .file_name()
        .map_or(FILE.into(), |n| n.to_string_lossy().into_owned());
    Ok(Loaded {
        lexicon: Lexicon::parse(&raw, &file)?,
        raw,
    })
}

/// 3.4: a notebook that already holds entries under another lexicon, or none, may not be read or written by a
/// run under this one. Only runs that use the notebook are checked.
pub fn check_notebook(
    sha: &str,
    mem: Option<&crate::protocol::MemorySettings>,
    runs_dir: &Path,
) -> Result<()> {
    use crate::protocol::{MemWrite, OnOff};
    let Some(m) = mem.filter(|m| m.read == OnOff::On || m.write != MemWrite::Off) else {
        return Ok(());
    };
    let path = match &m.notebook {
        Some(p) => runs_dir.join(p),
        None => runs_dir.join(crate::notebook::FILE),
    };
    let (entries, _) = crate::notebook::read(&path);
    let other = entries
        .iter()
        .filter(|(e, _)| e.lexicon.as_deref() != Some(sha))
        .count();
    if other > 0 {
        bail!(
            "the notebook holds {other} entries written under another lexicon or none; use a notebook of its own for this lexicon (--notebook)"
        );
    }
    Ok(())
}

// ---------------------------------------------------------------- what the player can read

struct Ctx {
    lex: Option<Lexicon>,
    /// (path text, placeholder), longest first.
    paths: Vec<(String, &'static str)>,
    /// Where `view.log` goes: set with a lexicon.
    log: Option<PathBuf>,
    run: PathBuf,
    /// Redact paths even without a role or an installed lexicon (`new` before the run exists).
    redact: bool,
}

static CTX: Mutex<Option<Ctx>> = Mutex::new(None);

fn ctx() -> std::sync::MutexGuard<'static, Option<Ctx>> {
    CTX.lock().unwrap_or_else(|e| e.into_inner())
}

fn add_forms(paths: &mut Vec<(String, &'static str)>, p: &Path, ph: &'static str) {
    let mut forms = vec![p.display().to_string()];
    if let Ok(a) = std::path::absolute(p) {
        forms.push(a.display().to_string());
    }
    if let Ok(c) = std::fs::canonicalize(p) {
        forms.push(c.display().to_string());
    }
    for f in forms.into_iter().filter(|f| f.len() > 1) {
        if !paths.iter().any(|(x, _)| *x == f) {
            paths.push((f, ph));
        }
    }
    paths.sort_by_key(|(f, _)| std::cmp::Reverse(f.len()));
}

/// Register the run for everything printed from here on: its lexicon (if any) and the paths to redact.
pub fn install_run(
    game: Option<&Path>,
    run: &Path,
    notebook: Option<&Path>,
    h: &Header,
) -> Result<()> {
    let lex = of_run(run, h)?;
    let mut paths = vec![];
    add_forms(&mut paths, run, "<run>");
    if let Some(g) = game {
        add_forms(&mut paths, g, "<game>");
    }
    if let Some(n) = notebook {
        add_forms(&mut paths, n, "<notebook>");
    }
    let log = lex.is_some().then(|| run.join(PRIVATE).join(VIEW_LOG));
    *ctx() = Some(Ctx {
        lex,
        paths,
        log,
        run: run.to_path_buf(),
        redact: false,
    });
    Ok(())
}

/// Before the run exists (`new`): the game dir, so the warnings of `Run::create` are path-free (the lexicon
/// is not applied yet: an error about a bad lexicon names its own words).
pub fn install_pre(game: &Path, redact: bool) {
    let mut paths = vec![];
    add_forms(&mut paths, game, "<game>");
    *ctx() = Some(Ctx {
        lex: None,
        paths,
        log: None,
        run: PathBuf::new(),
        redact,
    });
}

/// Stop recording what the player is shown in `view.log` for the rest of this process. For a call the run refuses outright (a step on a closed run): the
/// refusal is a harness sentence with no game words, and a refused command writes nothing into the directory it refuses.
pub fn stop_log() {
    if let Some(c) = ctx().as_mut() {
        c.log = None;
    }
}

/// Another path the player must not read (the notebook, once it is known).
pub fn add_path(p: &Path, placeholder: &'static str) {
    if let Some(c) = ctx().as_mut() {
        add_forms(&mut c.paths, p, placeholder);
    }
}

/// The installed lexicon, for `Show`.
pub fn current() -> Option<Lexicon> {
    ctx().as_ref().and_then(|c| c.lex.clone())
}

/// Under a role or a lexicon the player reads no path: `GRUESIGHT_ADAPTER_STDERR` defaults to a file in the run.
pub fn adapter_stderr_default() -> Option<PathBuf> {
    settings_role()?;
    let run = ctx()
        .as_ref()
        .map(|c| c.run.clone())
        .filter(|r| !r.as_os_str().is_empty());
    let p = run.map_or_else(
        || PathBuf::from("/dev/null"),
        |r| r.join(PRIVATE).join("adapter.stderr"),
    );
    if let Some(d) = p.parent().filter(|d| !d.exists()) {
        let _ = std::fs::create_dir_all(d);
    }
    Some(p)
}

fn settings_role() -> Option<String> {
    crate::settings::role()
}

fn active(c: &Option<Ctx>) -> bool {
    settings_role().is_some() || c.as_ref().is_some_and(|c| c.lex.is_some() || c.redact)
}

/// Absolute paths in free text: known ones by name, any other `/...` token as `<path>`.
fn redact(s: &str, paths: &[(String, &'static str)]) -> String {
    let mut t = s.to_string();
    for (p, ph) in paths {
        t = t.replace(p.as_str(), ph);
    }
    let cs: Vec<char> = t.chars().collect();
    let (mut out, mut i) = (String::with_capacity(t.len()), 0);
    while i < cs.len() {
        let starts = cs[i] == '/'
            && (i == 0 || cs[i - 1].is_whitespace() || "\"'(=[<:,".contains(cs[i - 1]))
            && cs
                .get(i + 1)
                .is_some_and(|c| c.is_alphanumeric() || "._~-".contains(*c));
        if starts {
            while i < cs.len() && !cs[i].is_whitespace() && !"\"'),;]>".contains(cs[i]) {
                i += 1;
            }
            out.push_str("<path>");
        } else {
            out.push(cs[i]);
            i += 1;
        }
    }
    out
}

/// What the player may read of `s`: paths redacted and the lexicon applied, when a role or a lexicon is set;
/// otherwise `s` unchanged.
pub fn scrub(s: &str) -> String {
    let g = ctx();
    if !active(&g) {
        return s.to_string();
    }
    let paths = g.as_ref().map_or(&[][..], |c| &c.paths[..]);
    let t = redact(s, paths);
    g.as_ref()
        .and_then(|c| c.lex.as_ref())
        .map_or(t.clone(), |l| l.apply(&t))
}

/// Paths only (output a daemon already mapped).
pub fn redact_only(s: &str) -> String {
    let g = ctx();
    if !active(&g) {
        return s.to_string();
    }
    redact(s, g.as_ref().map_or(&[][..], |c| &c.paths[..]))
}

/// `scrub` for JSON: string values only.
pub fn scrub_value(v: &Value) -> Value {
    match ctx().as_ref().and_then(|c| c.lex.as_ref()) {
        Some(l) => l.apply_value(v),
        None => v.clone(),
    }
}

/// Record text the player was shown (already mapped) in `view.log`, if a lexicon is set.
pub fn log_shown(text: &str) {
    let g = ctx();
    let Some(path) = g.as_ref().and_then(|c| c.log.as_ref()) else {
        return;
    };
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "{text}");
    }
}

/// `scrub`, and under a lexicon record it in `view.log`: for every text that bypasses `exec` (errors, `new`).
pub fn player_text(s: &str) -> String {
    let t = scrub(s);
    log_shown(&t);
    t
}

/// A line to stdout, scrubbed and logged.
pub fn say(s: &str) {
    println!("{}", player_text(s));
}

/// A line to stderr, scrubbed and logged.
pub fn warn(s: &str) {
    eprintln!("{}", player_text(s));
}

/// `out`, also appended (as written) to `view.log` while a lexicon is set.
pub struct Tee<'a, W: Write> {
    inner: &'a mut W,
    log: Option<std::fs::File>,
}

pub fn tee<W: Write>(out: &mut W) -> Tee<'_, W> {
    let log = ctx().as_ref().and_then(|c| c.log.clone()).and_then(|p| {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
            .ok()
    });
    Tee { inner: out, log }
}

impl<W: Write> Write for Tee<'_, W> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(b)?;
        if let Some(l) = &mut self.log {
            let _ = l.write_all(&b[..n]);
        }
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lex(toml: &str) -> Lexicon {
        Lexicon::parse(toml.as_bytes(), "t").unwrap()
    }

    const BASE: &str = r#"
forbid = ["SDLPoP"]
[[map]]
from = "Prince"
to = "runner"
[[map]]
from = "guard"
to = "sentry"
plural = "guards:sentries"
[[map]]
from = "fat guard"
to = "heavy sentry"
[[map]]
from = "kid"
to = "youth"
[[map]]
from = "the old man"
to = "the sage"
"#;

    #[test]
    fn tokens_are_letter_runs() {
        let l = lex(BASE);
        assert_eq!(
            l.apply("guard#2 sees guard_hurt and kid_hurt, 3 guards"),
            "sentry#2 sees sentry_hurt and youth_hurt, 3 sentries"
        );
        assert_eq!(
            l.apply("guarded unguard guardian"),
            "guarded unguard guardian",
            "a word is a whole letter run"
        );
        assert_eq!(l.apply("Prince(guard)/kid."), "Runner(sentry)/youth.");
        assert_eq!(
            l.apply("12 34 x=5 tick 600"),
            "12 34 x=5 tick 600",
            "numbers are untouched"
        );
    }

    #[test]
    fn case_follows_the_match() {
        let l = lex(BASE);
        assert_eq!(
            l.apply("PRINCE Prince prince pRINCE"),
            "RUNNER Runner runner runner"
        );
        assert_eq!(
            l.apply("Fat Guard, FAT GUARD, fat guard"),
            "Heavy sentry, HEAVY SENTRY, heavy sentry"
        );
    }

    #[test]
    fn longest_match_multiword_and_no_rescan() {
        let l = lex(BASE);
        assert_eq!(
            l.apply("a fat guard and a guard"),
            "a heavy sentry and a sentry"
        );
        assert_eq!(
            l.apply("fat\n  guard"),
            "heavy sentry",
            "a multi-word from matches across any whitespace"
        );
        assert_eq!(
            l.apply("fat, guard"),
            "fat, sentry",
            "punctuation is not whitespace"
        );
        assert_eq!(l.apply("the old man"), "the sage");
        // a replacement is never rescanned: `guard` -> `sentry`, and a `to` holding a `from` stays as written
        let r = lex("[[map]]\nfrom = \"a\"\nto = \"b\"\n[[map]]\nfrom = \"b\"\nto = \"c\"\n");
        assert_eq!(r.apply("a b"), "b c");
    }

    #[test]
    fn values_map_but_keys_and_numbers_do_not() {
        let l = lex(BASE);
        let v = serde_json::json!({"guard": ["a guard", 3, {"prince": "Prince"}], "n": 1.5});
        assert_eq!(
            l.apply_value(&v),
            serde_json::json!({"guard": ["a sentry", 3, {"prince": "Runner"}], "n": 1.5})
        );
    }

    #[test]
    fn sha_covers_the_normalized_map_only() {
        let a = lex(
            "forbid = [\"x\"]\n# c\n[[map]]\nfrom = \"guard\"\nto = \"sentry\"\n[[map]]\nfrom = \"kid\"\nto = \"youth\"\n",
        );
        let b = lex(
            "[[map]]\n from = \"KID\"\n to = \"youth\"\n\n[[map]]\nfrom=\"guard\"\nto=\"sentry\"\nplural=\"guards:sentries\"\n",
        );
        let c = lex(
            "[[map]]\nfrom = \"kid\"\nto = \"youth\"\n[[map]]\nfrom = \"guard\"\nto = \"sentry\"\n[[map]]\nfrom = \"guards\"\nto = \"sentries\"\n",
        );
        assert_ne!(a.sha, b.sha, "a plural is an entry");
        assert_eq!(
            b.sha, c.sha,
            "order, spacing, case of from and the plural spelling do not matter"
        );
        assert_eq!(a.sha, lex("forbid = [\"y\", \"z\"]\n[[map]]\nfrom = \"kid\"\nto = \"youth\"\n[[map]]\nfrom = \"guard\"\nto = \"sentry\"\n").sha, "forbid and comments are not in the sha");
    }

    #[test]
    fn invalid_files_are_errors() {
        let bad = |t: &str, want: &str| {
            let e = format!("{:#}", Lexicon::parse(t.as_bytes(), "t").unwrap_err());
            assert!(e.contains(want), "{t:?}: {e}");
        };
        bad("[[map]]\nfrom = \"hold\"\nto = \"x\"\n", "command word");
        bad("[[map]]\nfrom = \"x\"\nto = \"Help\"\n", "command word");
        bad("[[map]]\nfrom = \"scene\"\nto = \"x\"\n", "event kind");
        bad(
            "[[map]]\nfrom = \"a\"\nto = \"x\"\n[[map]]\nfrom = \"b\"\nto = \"X\"\n",
            "duplicate to",
        );
        bad(
            "[[map]]\nfrom = \"a\"\nto = \"x\"\n[[map]]\nfrom = \"A\"\nto = \"y\"\n",
            "duplicate from",
        );
        bad("[[map]]\nfrom = \" \"\nto = \"x\"\n", "empty");
        bad("[[map]]\nfrom = \"a\"\nto = \"\"\n", "empty");
        bad("[[map]]\nfrom = \"a_b\"\nto = \"x\"\n", "must be words");
        bad(
            "[[map]]\nfrom = \"a\"\nto = \"x\"\nplural = \"as\"\n",
            "plural",
        );
        bad("forbid = [\"\"]\n", "forbid");
        bad(
            "[[map]]\nfrom = \"a\"\nto = \"x\"\nbogus = 1\n",
            "unknown field",
        );
    }

    #[test]
    fn counts_and_redaction() {
        let l = lex(BASE);
        let c: HashMap<_, _> = l
            .count_froms("a Guard, two guards, a fat guard, kid_hurt")
            .into_iter()
            .collect();
        assert_eq!(
            (
                c["guard"],
                c["guards"],
                c["fat guard"],
                c["kid"],
                c["prince"]
            ),
            (1, 1, 1, 1, 0)
        );
        let paths = vec![("/g/game".to_string(), "<game>")];
        assert_eq!(
            redact("no /g/game/runs/x or /etc/hosts, (/tmp/x) 3/4 a/b", &paths),
            "no <game>/runs/x or <path>, (<path>) 3/4 a/b"
        );
    }

    /// The example SDLPoP lexicon is valid against the adapter's buttons and event kinds.
    #[test]
    fn the_sdlpop_lexicon_is_valid() {
        let raw = include_str!("../tests/fixtures/lexicon_sdlpop.toml");
        let l = Lexicon::parse(raw.as_bytes(), "sdlpop.toml").unwrap();
        for name in [
            "left",
            "right",
            "up",
            "down",
            "shift",
            "room_enter",
            "level_start",
            "level_clear",
            "death",
            "level_restart",
            "guard_enter",
            "guard_exit",
            "hp_change",
            "guard_hp_change",
            "potion",
            "sword_pickup",
            "gate_open",
            "gate_close",
            "sound",
            "game_over",
        ] {
            assert!(
                !l.froms().contains(&name.to_string()) && !l.entries.iter().any(|e| e.to == name),
                "{name}"
            );
        }
        assert_eq!(l.apply("The Prince is dead. meet_jaffar princess_door kid_hurt FAT GUARD potion (small, red) hp"), "The Runner is dead. meet_warden lady_door kid_hurt FAT GUARD potion (small, red) hp");
        for must in ["sdlpop", "prince of persia", "jaffar"] {
            assert!(l.forbid.contains(&must.to_string()));
        }
    }
}
