//! The per-game notebook: short plain-text facts a player keeps for later
//! runs. The model writes plain text only; the tool adds the run, tick, build, writer, evidence and id.
//! Entries are hypotheses: they never override observations.
//!
//! One append-only list of entries per notebook file (`<runs_dir>/notebook.jsonl`, or `--notebook PATH` as an arm namespace).
//! A stored run's notes go to the workspace database first (`store::notes`), and the file, which every reader reads, is then
//! written from it. A run that is in no database appends to the file alone; the next stored note takes those lines in. Replay never reads it; an autoplay invocation reads a content-addressed
//! snapshot instead.

use crate::config::Game;
use crate::experience;
use crate::player_text::{self as t, PlayerText};
use crate::protocol::*;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const FILE: &str = "notebook.jsonl";
/// The storage limit: a notebook line is at most this many bytes besides its note text. The text itself is limited by
/// the run's `note_limit` (characters, enforced in `build_entry`), so a long limit with wide characters still fits.
const MAX_LINE: usize = 2048;
/// Event ids kept as automatic evidence.
const EVIDENCE_EVENTS: usize = 4;

/// `--notes`: whether the notebook is shown, and to whom (display only; writing is never prompted).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum, Serialize, Deserialize)]
#[value(rename_all = "lower")]
#[serde(rename_all = "lowercase")]
pub enum Notes {
    #[default]
    Off,
    /// The planner (and the act agent) read it.
    Planner,
    /// The planner and the policy read it.
    Both,
}

impl Notes {
    pub fn on(self) -> bool {
        self != Notes::Off
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub run: String,
    pub tick: u64,
    pub event_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Writer {
    pub mode: Mode,
    pub strict: bool,
    pub facts: Vec<String>,
}

/// A checkable value on a note. No longer written; notes made before 2026-12-30 may carry one, and it is still read and checked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Claim {
    pub key: String,
    pub tenths: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub fact: String,
    pub evidence: Vec<Evidence>,
    pub by: String,
    pub created: String,
    pub build: Option<String>,
    pub writer: Writer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
    /// Withdraws the entry it names. No longer written, still honoured.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retracted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim: Option<Claim>,
    /// Who made the note (`memory.filter` matches it); absent on notes written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The model that wrote it (`memory.filter` matches it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// sha256 of the lexicon the writer's run was under (spec 3.4); absent = none (and on legacy notes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lexicon: Option<String>,
    /// The level and room of the scene active at the evidence tick (the harness fills them; not in the id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<i64>,
}

/// A snapshot name read from a run file: exactly 64 lowercase hex chars (never a path).
pub fn valid_sha(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A run id read from a notebook line: one normal path component (no separator, `..`, empty or absolute).
pub fn valid_run_id(s: &str) -> bool {
    let mut c = Path::new(s).components();
    !s.contains('\\')
        && matches!((c.next(), c.next()), (Some(std::path::Component::Normal(n)), None) if n == std::ffi::OsStr::new(s))
}

pub fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// First 8 hex chars of sha256(fact || evidence). The empty middle part held a claim, which a note can no longer carry.
fn content_id(fact: &str, evidence: &[Evidence]) -> String {
    let evidence = serde_json::to_string(evidence).unwrap_or_default();
    sha_hex(format!("{fact}||{evidence}").as_bytes())[..8].to_string()
}

/// The notebook file of a game (or the arm namespace given by `--notebook`).
pub fn path_for(game: &Game, notebook: Option<&Path>) -> PathBuf {
    notebook.map_or_else(|| game.runs_dir().join(FILE), Path::to_path_buf)
}

// ---------------------------------------------------------------- file

/// Parsed lines (with their raw text) and the number of unreadable ones. A missing file is empty.
pub fn read(path: &Path) -> (Vec<(Entry, String)>, usize) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return (vec![], 0);
    };
    let (mut ok, mut bad) = (vec![], 0);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<Entry>(line) {
            Ok(e) => ok.push((e, line.to_string())),
            Err(_) => bad += 1, // a torn line (a writer died mid-line) or foreign text: skipped
        }
    }
    (ok, bad)
}

/// An entry's line, refused when what it holds besides the text is too long.
fn line_of(e: &Entry) -> Result<String> {
    let line = serde_json::to_string(e)?;
    // what the line holds besides the text, measured against the text as written (escaped): an escape-heavy note is not refused for its own escapes
    let escaped = serde_json::to_string(&e.fact)?.len().saturating_sub(2);
    let overhead = line.len().saturating_sub(escaped);
    if overhead >= MAX_LINE {
        return Err(crate::outcome::coded(
            "note_too_long",
            t::fill(
                t::NOTE_STORAGE_LONG,
                &[
                    ("len", &overhead.to_string()),
                    ("limit", &MAX_LINE.to_string()),
                ],
            ),
        ));
    }
    Ok(line)
}

/// A notebook file's lines, refused unless storing them and writing them back gives the same bytes: every line an entry with
/// its own id, none blank or torn.
pub fn clean_lines(text: &str) -> Result<Vec<String>> {
    anyhow::ensure!(
        text.is_empty() || text.ends_with('\n'),
        "the last line is torn"
    );
    let mut ids = std::collections::BTreeSet::new();
    text.split_terminator('\n')
        .enumerate()
        .map(|(i, l)| {
            let e: Entry =
                serde_json::from_str(l).with_context(|| format!("line {} is not a note", i + 1))?;
            anyhow::ensure!(ids.insert(e.id), "line {} repeats an id", i + 1);
            Ok(l.to_owned())
        })
        .collect()
}

/// A notebook file held under its lock, with its place in the workspace database.
struct Stored {
    conn: rusqlite::Connection,
    path: PathBuf,
    name: String,
    _lock: std::fs::File,
}

impl Stored {
    fn open(workspace: &Path, path: &Path) -> Result<Stored> {
        let conn = crate::store::open(workspace)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .with_context(|| crate::player_text::opening(path))?;
        lock.lock()
            .with_context(|| format!("locking {}", path.display()))?;
        let path = path.canonicalize()?;
        let name = crate::store::notes::name_of(&workspace.canonicalize()?, &path);
        Ok(Stored {
            conn,
            path,
            name,
            _lock: lock,
        })
    }

    /// Bring the database and the file together, run `f` on the database, and write the file from it. What the file may hold that the database does
    /// not: nothing (a crash after a commit, or a deleted file: it is written again), or more entries (written by a run in no database: they are
    /// taken in). With `strict` a line that is not an entry is refused; else the file as it was is kept beside it. Any other difference means that
    /// somebody changed the file, and nothing is written.
    fn write<T>(
        &mut self,
        strict: bool,
        f: impl FnOnce(&rusqlite::Transaction, &str) -> Result<T>,
    ) -> Result<T> {
        use crate::store::notes::{add, bytes, entries};
        let raw = std::fs::read(&self.path)?;
        let (path, name) = (&self.path, &self.name);
        let out = crate::store::write_tx(&mut self.conn, |tx| {
            let have = bytes(&entries(tx, name, 0)?);
            // a restart that stopped after its commit left the archived notes in the file: they are not new ones
            let archived = if have.is_empty() {
                bytes(&crate::store::notes::last_archived(tx, name)?)
            } else {
                String::new()
            };
            let new = raw.strip_prefix(archived.as_bytes()).unwrap_or(&raw);
            if !have.as_bytes().starts_with(new) {
                let more = new.strip_prefix(have.as_bytes()).with_context(|| format!("{} was changed outside playtrace: its lines are not the ones the database holds. Put them back, or keep them under another name", shown_path(path)))?;
                let more = String::from_utf8_lossy(more);
                let lines = match clean_lines(&more) {
                    Ok(l) => l,
                    Err(e) if strict => {
                        return Err(e.context(format!(
                            "{} is not a clean notebook, so it is not stored",
                            shown_path(path)
                        )));
                    }
                    Err(_) => {
                        let mut kept = path.clone().into_os_string();
                        kept.push(format!(".unclean-{}", &sha_hex(&raw)[..8]));
                        std::fs::write(&kept, &raw)?;
                        more.lines()
                            .filter(|l| serde_json::from_str::<Entry>(l).is_ok())
                            .map(str::to_owned)
                            .collect()
                    }
                };
                add(tx, name, &lines)?;
            }
            f(tx, name)
        })?;
        let want = bytes(&entries(&self.conn, &self.name, 0)?);
        match want.as_bytes().strip_prefix(raw.as_slice()) {
            Some(rest) => std::fs::OpenOptions::new()
                .append(true)
                .open(&self.path)?
                .write_all(rest)?,
            None => std::fs::write(&self.path, &want)?,
        }
        Ok(out)
    }
}

/// Add `e` to the notebook of the run at `dir`: to the workspace database and its file, or to the file alone when the run is in no database.
/// A duplicate id is a no-op (`false`).
pub fn append_for(dir: &Path, game: Option<&Path>, path: &Path, e: &Entry) -> Result<bool> {
    if crate::store::runs::read_run_id(dir)?.is_none() {
        return append(path, e);
    }
    let (workspace, _) = crate::workspace::locate(dir, game)?;
    if !workspace.join(crate::store::DB_FILE).exists() {
        return append(path, e);
    }
    let line = line_of(e)?;
    Stored::open(&workspace, path)?.write(false, |tx, name| {
        Ok(crate::store::notes::add(tx, name, &[line])? == 1)
    })
}

#[derive(clap::Subcommand)]
pub enum NotebookCmd {
    /// Store notebook files written before notes were in the database. Each must be clean (one note per line, none torn or repeated), or it is refused.
    Import {
        #[arg(required = true, value_name = "FILE")]
        files: Vec<PathBuf>,
    },
    /// Start a notebook again from empty. The database keeps its entries as an older generation.
    Restart { file: PathBuf },
    /// Check that the database holds the notebook a run started with: exit 0 when the first `--entries` notes of FILE (now, or before a restart) hash to `--sha256`.
    Holds {
        file: PathBuf,
        #[arg(long)]
        entries: usize,
        #[arg(long)]
        sha256: String,
    },
}

/// `playtrace notebook ...`. The workspace is `PLAYTRACE_WORKSPACE`, else the file's own folder (a game's runs folder).
pub fn notebook_command(cmd: NotebookCmd) -> Result<()> {
    let workspace = |f: &Path| {
        crate::store::workspace_for(
            f.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )
    };
    let existing = |f: &Path| -> Result<Stored> {
        anyhow::ensure!(f.is_file(), "no such file: {}", f.display());
        Stored::open(&workspace(f)?, f)
    };
    match cmd {
        NotebookCmd::Import { files } => {
            let mut failed = 0;
            for f in &files {
                match existing(f).and_then(|mut s| {
                    s.write(true, |tx, name| {
                        Ok(crate::store::notes::entries(tx, name, 0)?.len())
                    })
                }) {
                    Ok(n) => println!("{}: {n} notes", f.display()),
                    Err(e) => {
                        failed += 1;
                        println!("{}: NOT imported: {e:#}", f.display());
                    }
                }
            }
            anyhow::ensure!(
                failed == 0,
                "{failed} of {} notebook(s) not imported",
                files.len()
            );
        }
        NotebookCmd::Restart { file } => {
            match existing(&file)?.write(true, crate::store::notes::restart)? {
                Some(g) => println!("restarted; the notes before are generation {g}"),
                None => println!("already empty"),
            }
        }
        NotebookCmd::Holds {
            file,
            entries,
            sha256,
        } => {
            let workspace = workspace(&file)?;
            let name =
                crate::store::notes::name_of(&workspace.canonicalize()?, &file.canonicalize()?);
            let g = crate::store::notes::find(
                &crate::store::open(&workspace)?,
                &name,
                entries,
                &sha256,
            )?;
            println!(
                "generation {}",
                g.with_context(|| format!(
                    "no generation of {name} starts with {entries} notes of sha256 {sha256}"
                ))?
            );
        }
    }
    Ok(())
}

/// Append `e` to the file alone, under an exclusive `flock`. A torn last line (no newline) gets one first so the new line stays
/// whole. A duplicate id is a no-op (`false`).
fn append(path: &Path, e: &Entry) -> Result<bool> {
    let line = line_of(e)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| crate::player_text::opening(path))?;
    f.lock()
        .with_context(|| format!("locking {}", path.display()))?;
    let existing = std::fs::read(path).unwrap_or_default();
    let ids_have = String::from_utf8_lossy(&existing)
        .lines()
        .any(|l| serde_json::from_str::<Entry>(l).is_ok_and(|x| x.id == e.id));
    if ids_have {
        return Ok(false);
    }
    let torn = existing.last().is_some_and(|b| *b != b'\n');
    let buf = format!("{}{line}\n", if torn { "\n" } else { "" });
    f.write_all(buf.as_bytes())?;
    Ok(true)
}

/// The current entries: later entries replace the ones they name, retractions remove theirs, and a
/// retraction itself is never shown.
pub fn current(all: &[(Entry, String)]) -> Vec<&(Entry, String)> {
    let replaced: Vec<&str> = all
        .iter()
        .filter_map(|(e, _)| e.replaces.as_deref())
        .collect();
    all.iter()
        .filter(|(e, _)| !e.retracted && !replaced.contains(&e.id.as_str()))
        .collect()
}

// ---------------------------------------------------------------- writing

/// Everything about `run` the tool adds to a note.
pub struct Origin {
    pub header: Header,
    pub run: String,
    pub tick: u64,
    /// `run_end` is written.
    pub closed: bool,
}

impl Origin {
    pub fn of(dir: &Path) -> Result<Origin> {
        let trace = crate::run::read_jsonl::<TraceRecord>(&dir.join(crate::run::TRACE))?;
        let closed = trace.iter().any(
            |r| matches!(r, TraceRecord::Event(e) if e.kind == EventKind::Core(CoreKind::RunEnd)),
        );
        let Some(TraceRecord::Header(header)) = trace.into_iter().next() else {
            bail!("{}: first line is not a header", dir.display());
        };
        let inputs: Vec<InputRecord> = crate::run::read_jsonl(&dir.join(crate::run::INPUTS))?;
        let tick = inputs.iter().map(|i| u64::from(i.frames)).sum();
        let run = std::path::absolute(dir)?
            .file_name()
            .map_or("run".into(), |n| n.to_string_lossy().into_owned());
        Ok(Origin {
            header,
            run,
            tick,
            closed,
        })
    }

    pub fn build(&self) -> Option<String> {
        self.header
            .build
            .as_ref()
            .map(|b| b.commit.chars().take(7).collect())
    }
}

/// `tick:kind:n` ids of the last game events at or before the run's tick (`n`: index among that kind's
/// events at that tick, sorted by canonical JSON).
fn event_ids(dir: &Path, tick: u64) -> Result<Vec<String>> {
    let trace: Vec<TraceRecord> = crate::run::read_jsonl(&dir.join(crate::run::TRACE))?;
    let games: Vec<(&u64, &String, String)> = trace
        .iter()
        .filter_map(|r| match r {
            TraceRecord::Event(e) if e.tick <= tick => match &e.kind {
                EventKind::Game(k) => Some((&e.tick, k, e.data.to_string())),
                _ => None,
            },
            _ => None,
        })
        .collect();
    let tail = games.len().saturating_sub(EVIDENCE_EVENTS);
    Ok(games[tail..]
        .iter()
        .map(|(t, k, d)| {
            let mut same: Vec<&String> = games
                .iter()
                .filter(|(t2, k2, _)| t2 == t && k2 == k)
                .map(|(_, _, d)| d)
                .collect();
            same.sort();
            format!("{t}:{k}:{}", same.iter().position(|x| *x == d).unwrap_or(0))
        })
        .collect())
}

/// A note is one line of plain text with no contact details: no control character (a newline would forge NOTES
/// lines) and nothing shaped like an email address (local part, at sign, dotted domain).
fn check_text(fact: &str) -> Result<()> {
    if fact.chars().any(char::is_control) {
        return Err(crate::outcome::coded("note_bad_text", t::NOTE_CONTROL_CHAR));
    }
    if has_email(fact) {
        return Err(crate::outcome::coded("note_bad_text", t::NOTE_EMAIL));
    }
    Ok(())
}

/// An email address anywhere in `s`: local part of `[A-Za-z0-9._%+-]`, dot-separated labels, alphabetic tld of 2+.
fn has_email(s: &str) -> bool {
    let local = |c: char| c.is_ascii_alphanumeric() || "._%+-".contains(c);
    let b: Vec<char> = s.chars().collect();
    b.iter()
        .enumerate()
        .filter(|(_, c)| **c == '@')
        .any(|(i, _)| {
            if i == 0 || !local(b[i - 1]) {
                return false;
            }
            let dom: String = b[i + 1..]
                .iter()
                .take_while(|c| c.is_ascii_alphanumeric() || **c == '-' || **c == '.')
                .collect();
            let labels: Vec<&str> = dom.trim_end_matches('.').split('.').collect();
            labels.len() >= 2
                && labels.iter().all(|l| !l.is_empty())
                && labels
                    .last()
                    .is_some_and(|t| t.len() >= 2 && t.chars().all(|c| c.is_ascii_alphabetic()))
        })
}

/// Build the entry the tool writes for a plain-text note on the run in `dir`.
/// `source` and `model` come from the run's settings, never
/// from the caller: a run without the new header fields writes neither. `limit` is the run's `note_limit` in Unicode scalar values.
/// `source` is a harness-set stamp (`--source`, `PLAYTRACE_NOTE_SOURCE`) that replaces the one derived from `memory.write`.
pub fn build_entry(
    dir: &Path,
    fact: &str,
    by: &str,
    replaces: Option<&str>,
    limit: u64,
    source_stamp: Option<&str>,
) -> Result<Entry> {
    let o = Origin::of(dir)?;
    if fact.trim().is_empty() {
        return Err(crate::outcome::coded("note_empty", t::NOTE_EMPTY));
    }
    let len = fact.trim().chars().count();
    if len as u64 > limit {
        return Err(crate::outcome::coded(
            "note_too_long",
            t::fill(
                t::NOTE_TOO_LONG,
                &[("len", &len.to_string()), ("limit", &limit.to_string())],
            ),
        ));
    }
    check_text(fact.trim())?;
    let tick = o.tick;
    let evidence = vec![Evidence {
        run: o.run.clone(),
        tick,
        event_ids: event_ids(dir, tick)?,
    }];
    let st = crate::settings::RunSettings::of(&o.header);
    let who = st.who.as_ref();
    let (source, model) = match (st.fresh, st.write) {
        (false, _) | (_, MemWrite::Off) => (None, None),
        (_, MemWrite::Free) => (Some("play"), who.and_then(|w| w.player_model.clone())),
        (_, MemWrite::ReflectSelf) => (
            Some("reflect-self"),
            who.and_then(|w| w.player_model.clone()),
        ),
        (_, MemWrite::ReflectWriter) => (
            Some("reflect-writer"),
            who.and_then(|w| w.writer_model.clone()),
        ),
    };
    let source = source_stamp.or(source);
    let (level, room) = scene_keys(dir, &o.header, tick)?;
    let mut e = Entry {
        id: content_id(fact, &evidence),
        fact: fact.trim().to_string(),
        evidence,
        by: by.to_string(),
        created: humantime::format_rfc3339_seconds(std::time::SystemTime::now()).to_string(),
        build: o.build(),
        writer: Writer {
            mode: o.header.mode,
            strict: o.header.strict,
            facts: crate::facts::Facts::of(&o.header).names(),
        },
        replaces: replaces.map(String::from),
        retracted: false,
        claim: None,
        source: source.map(String::from),
        model,
        lexicon: st.lexicon.clone(),
        level,
        room,
    };
    if let Some(r) = replaces {
        // the id covers what it replaces, so replacing two entries by the same words stays two entries
        e.id = sha_hex(format!("{}|{r}|false", e.id).as_bytes())[..8].to_string();
    }
    Ok(e)
}

/// `level` and `room` of the scene active at `tick` (the game's scene events carry them; none = none).
fn scene_keys(dir: &Path, header: &Header, tick: u64) -> Result<(Option<i64>, Option<i64>)> {
    let trace: Vec<TraceRecord> = crate::run::read_jsonl(&dir.join(crate::run::TRACE))?;
    let events: Vec<&TraceEvent> = trace
        .iter()
        .filter_map(|r| {
            if let TraceRecord::Event(e) = r {
                Some(e)
            } else {
                None
            }
        })
        .collect();
    let view = crate::facts::View::of_run(header, false, None)?;
    Ok(
        crate::recap::scene_at(header, &events, tick).map_or((None, None), |s| {
            let d = crate::recap::scene_data(s, &view);
            (d["level"].as_i64(), d["room"].as_i64())
        }),
    )
}

// ---------------------------------------------------------------- reading

/// How an entry stands against what the evidence run shows.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Checked,
    /// The observed value, in tenths.
    Contradicted(i64),
    Unchecked,
    OldBuild,
}

impl Status {
    /// The tag a player reads (the words are `player_text::TAG_*`); a player sees it only when the run's `claims_told` is true.
    pub fn tag(&self) -> PlayerText {
        match self {
            Status::Checked => t::TAG_CHECKED.text(),
            Status::Contradicted(x) => {
                t::fill(t::TAG_CONTRADICTED, &[("saw", &experience::fmt_tenths(*x))])
            }
            Status::Unchecked => t::TAG_UNCHECKED.text(),
            Status::OldBuild => t::TAG_OLD_BUILD.text(),
        }
    }
}

/// Whether a reader of the run in `dir` sees the status tags: an operator always does; under a player role only when the run's
/// `claims_told` is true (design section 11: telling players their claims are checked is a plan setting, default not told).
/// The harness checks the claims either way; only what the player reads changes. A run whose settings cannot be read hides them.
pub fn tags_shown(dir: Option<&Path>, game: Option<&Path>) -> bool {
    !crate::outcome::role()
        || dir
            .and_then(|d| crate::player_text::read_knobs(d, game).ok())
            .is_some_and(|k| k.claims_told)
}

/// Where the reader sits: the notebook's game (to find evidence runs), the reader's build, and whether
/// it is a blind or strict reader (they hide entries written under told or the oracle, and human ones).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reader {
    pub path: PathBuf,
    pub runs_dir: PathBuf,
    pub build: Option<String>,
    pub blind_like: bool,
    /// NOTES shows at most this many entries ("5 of 12"): `memory.shown`.
    #[serde(default = "default_shown")]
    pub shown: usize,
    /// `memory.filter`: only notes with this source and/or model; notes without the field never match.
    #[serde(default)]
    pub filter: Option<NoteFilter>,
    /// The reader's channel set (2.2), on a run with the new fields; `None` = the legacy rule.
    #[serde(default)]
    pub channels: Option<Vec<String>>,
    /// A reader of a run reads only notes written under its own lexicon (`lexicon`, or none); `false` = any (the
    /// operator's listing).
    #[serde(default)]
    pub same_lexicon: bool,
    /// The reader's lexicon sha.
    #[serde(default)]
    pub lexicon: Option<String>,
    /// Whether NOTES shows each note's status tag (`tags_shown`).
    #[serde(default = "yes")]
    pub tags: bool,
}

fn yes() -> bool {
    true
}

/// A note's channel set (2.2): what its writer was shown, by 1.6. A human note is {told}; an oracle note has `oracle`.
fn writer_channels(e: &Entry) -> Vec<String> {
    if e.by == "human" {
        return vec!["told".into()];
    }
    let mut set: Vec<String> = crate::facts::effective(
        e.writer.mode,
        e.writer.strict,
        &crate::facts::Facts::from_names(&e.writer.facts),
    )
    .set
    .into_iter()
    .map(String::from)
    .collect();
    if e.writer.facts.iter().any(|f| f == "oracle") {
        set.push("oracle".into());
    }
    set
}

fn default_shown() -> usize {
    crate::settings::DEFAULT_SHOWN
}

/// Check a claim against the run it came from. `Err` names why that cannot be done (the run is missing).
pub fn check_claim(runs_dir: &Path, e: &Entry) -> Result<Status, String> {
    let Some(c) = &e.claim else {
        return Ok(Status::Unchecked);
    };
    let ev = e.evidence.first().ok_or("no evidence")?;
    if !valid_run_id(&ev.run) {
        return Err(format!("evidence run {:?} is not a run id", ev.run));
    }
    let dir = runs_dir.join(&ev.run);
    if !dir.join(crate::run::TRACE).is_file() {
        return Err(format!("evidence run {} is missing", ev.run));
    }
    let o = Origin::of(&dir).map_err(|x| format!("{x:#}"))?;
    let src = experience::load(&dir, o.header.tick_rate, ev.tick).map_err(|x| format!("{x:#}"))?;
    let Some(saw) = experience::observed(&src, ev.tick, &c.key) else {
        return Ok(Status::Unchecked);
    };
    let tol = experience::CLAIMS
        .iter()
        .find(|(k, _)| *k == c.key)
        .map_or(0, |c| c.1);
    // |observed - claimed| > tol% of claimed, in integers
    Ok(if (saw - c.tenths).abs() * 100 > tol * c.tenths {
        Status::Contradicted(saw)
    } else {
        Status::Checked
    })
}

impl Reader {
    pub fn new(path: PathBuf, runs_dir: PathBuf, h: &Header) -> Reader {
        let s = crate::settings::RunSettings::of(h);
        Reader {
            path,
            runs_dir,
            build: h.build.as_ref().map(|b| b.commit.chars().take(7).collect()),
            blind_like: s.mode == Mode::Blind || s.strict,
            shown: s.shown,
            filter: s.filter,
            channels: s.fresh.then(|| {
                crate::facts::effective(s.mode, s.strict, &s.facts)
                    .set
                    .into_iter()
                    .map(String::from)
                    .collect()
            }),
            same_lexicon: true,
            lexicon: s.lexicon,
            tags: true,
        }
    }

    /// Show (or hide) the status tags; see `tags_shown`.
    pub fn tags(mut self, on: bool) -> Reader {
        self.tags = on;
        self
    }

    /// A call-level `--strict` makes a reader of a non-strict run strict too (its view is, so its notes must be).
    pub fn strict(mut self, on: bool) -> Reader {
        self.blind_like |= on;
        if on && let Some(c) = &mut self.channels {
            c.retain(|x| x != "authored"); // the 1.6 table: strict drops `authored`
        }
        self
    }

    /// Whether this reader may read `e` at all (12.1, provenance filter): a blind or strict reader ignores human
    /// notes, notes written under told or the oracle, and notes without run evidence (every tool-written note has it).
    pub fn allows(&self, e: &Entry) -> bool {
        let matches = self.filter.as_ref().is_none_or(|f| {
            f.source
                .as_ref()
                .is_none_or(|v| e.source.as_ref() == Some(v))
                && f.model.as_ref().is_none_or(|v| e.model.as_ref() == Some(v))
        });
        let channels = match &self.channels {
            None => {
                !self.blind_like
                    || !(e.by == "human"
                        || e.evidence.is_empty()
                        || e.writer.facts.iter().any(|f| f == "told" || f == "oracle"))
            }
            Some(set) => {
                writer_channels(e).iter().all(|c| set.contains(c))
                    && (!self.blind_like || !e.evidence.is_empty())
            }
        };
        matches && channels && (!self.same_lexicon || e.lexicon == self.lexicon)
    }

    pub fn status(&self, e: &Entry) -> Status {
        if self.build.is_some() && e.build.is_some() && self.build != e.build {
            return Status::OldBuild;
        }
        check_claim(&self.runs_dir, e).unwrap_or(Status::Unchecked)
    }

    /// The lines of the notebook this reader may read, raw.
    pub fn visible_lines(&self) -> Vec<String> {
        read(&self.path)
            .0
            .into_iter()
            .filter(|(e, _)| self.allows(e))
            .map(|(_, raw)| raw)
            .collect()
    }

    /// The NOTES block for these notebook lines, or `None` when nothing is left to show.
    pub fn block(&self, raw_lines: &[String]) -> Option<PlayerText> {
        let all: Vec<(Entry, String)> = raw_lines
            .iter()
            .filter_map(|l| {
                serde_json::from_str::<Entry>(l)
                    .ok()
                    .map(|e| (e, l.clone()))
            })
            .collect();
        let mut shown: Vec<(&Entry, Status)> = current(&all)
            .into_iter()
            .map(|(e, _)| (e, self.status(e)))
            .collect();
        if shown.is_empty() {
            return None;
        }
        let total = shown.len();
        shown.reverse(); // newest first
        shown.sort_by_key(|(_, s)| matches!(s, Status::Contradicted(_))); // stable: contradicted last
        shown.truncate(self.shown);
        let mut out = t::fill(
            t::NOTES_HEADER,
            &[
                ("shown", &shown.len().to_string()),
                ("total", &total.to_string()),
            ],
        );
        for (e, s) in &shown {
            let line = if self.tags {
                t::fill(
                    t::NOTES_BLOCK_LINE,
                    &[("id", &e.id), ("tag", s.tag().as_str()), ("fact", &e.fact)],
                )
            } else {
                t::fill(
                    t::NOTES_BLOCK_LINE_UNTAGGED,
                    &[("id", &e.id), ("fact", &e.fact)],
                )
            };
            out = out.then(&line);
        }
        Some(out)
    }

    /// Write the content-addressed snapshot of what this reader may read into `<run>/autoplay/notes/`.
    /// Returns `(n lines, sha256)`; an empty notebook is a snapshot too (so the run records it was empty).
    pub fn snapshot(&self, run_dir: &Path) -> Result<(usize, String)> {
        let lines = self.visible_lines();
        let mut text = lines.join("\n");
        if !text.is_empty() {
            text.push('\n');
        }
        let sha = sha_hex(text.as_bytes());
        let dir = run_dir.join("autoplay").join("notes");
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(format!("{sha}.jsonl"));
        if !file.exists() {
            std::fs::write(&file, text)?; // content-addressed: an existing file is the same bytes
        }
        Ok((lines.len(), sha))
    }
}

/// The first `n` complete lines of a snapshot (`export-imitation` rebuilds the block from these).
pub fn snapshot_lines(run_dir: &Path, sha: &str, n: usize) -> Option<Vec<String>> {
    if !valid_sha(sha) {
        crate::lexicon::warn(&format!(
            "warning: ignoring notes snapshot name {sha:?}: not a sha256"
        ));
        return None;
    }
    let text = std::fs::read_to_string(
        run_dir
            .join("autoplay")
            .join("notes")
            .join(format!("{sha}.jsonl")),
    )
    .ok()?;
    let lines: Vec<String> = text.lines().map(String::from).collect();
    (lines.len() >= n).then(|| lines[..n].to_vec())
}

// ---------------------------------------------------------------- CLI

pub struct NoteArgs<'a> {
    pub run: &'a Path,
    pub text: &'a str,
    pub replaces: Option<&'a str>,
    pub by: &'a str,
    pub game: Option<&'a Path>,
    pub notebook: Option<&'a Path>,
    /// A harness-set source for the entry (`--source`, else `PLAYTRACE_NOTE_SOURCE`); `None` derives it from `memory.write`.
    pub source: Option<&'a str>,
}

/// Whether `memory.write` makes this run's notes a closed-run activity.
pub fn is_reflect(w: MemWrite) -> bool {
    matches!(w, MemWrite::ReflectSelf | MemWrite::ReflectWriter)
}

/// Notes are off unless the run's own settings turn them on (`memory.write`). A run without memory settings takes a note only into
/// a notebook the caller names (`--notebook`), as the MCP connector does for such a run.
fn check_write(o: &Origin, a: &NoteArgs) -> Result<()> {
    let st = crate::settings::RunSettings::of(&o.header);
    let refuse = |m: PlayerText| Err(crate::outcome::coded("notes_off", m));
    if !st.fresh {
        return if a.notebook.is_some() {
            Ok(())
        } else {
            refuse(t::NOTES_NOT_ON.text())
        };
    }
    match st.write {
        MemWrite::Off => refuse(t::NOTE_WRITE_OFF.text()),
        w if is_reflect(w) && !o.closed => bail!(
            "{}",
            t::fill(
                t::NOTE_AFTER_CLOSE,
                &[(
                    "mode",
                    if w == MemWrite::ReflectSelf {
                        "reflect-self"
                    } else {
                        "reflect-writer"
                    }
                )]
            )
        ),
        _ => Ok(()),
    }
}

/// A source id is a short slug: letters, digits, `-` and `_`, at most 64 characters.
pub fn valid_source(s: &str) -> Result<&str> {
    if s.is_empty()
        || s.len() > 64
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        bail!(t::NOTE_SOURCE_BAD);
    }
    Ok(s)
}

/// `playtrace save-note "text"` and `replace-note ID "text"`: append and echo the note as the reader will see it.
pub fn note(a: &NoteArgs) -> Result<()> {
    let game = Game::for_run_live(a.run, a.game)?;
    let path = path_for(
        &game,
        crate::settings::notebook_for(
            crate::settings::header_of(a.run).as_ref(),
            &game.runs_dir(),
            a.notebook,
        )?
        .as_deref(),
    );
    let o = Origin::of(a.run)?;
    crate::lexicon::install_run(Some(&game.dir), a.run, Some(&path), &o.header)?;
    check_write(&o, a)?;
    let source = a.source.map(valid_source).transpose()?;
    // a run whose row the resolved database does not hold is read by its files' own rule (the default limit), as `recap` does
    let limit = crate::player_text::read_knobs_or_default(a.run, Some(&game.dir))?.note_limit;
    let e = build_entry(a.run, a.text, a.by, a.replaces, limit, source)?;
    if let Some(r) = a.replaces {
        let (all, _) = read(&path);
        if !all.iter().any(|(x, _)| x.id == r) {
            return Err(crate::outcome::coded(
                "no_such_note",
                t::fill(t::NO_SUCH_NOTE, &[("id", r), ("where", &shown_path(&path))]),
            ));
        }
    }
    let fresh = append_for(a.run, a.game, &path, &e)?;
    let reader = Reader::new(path.clone(), game.runs_dir(), &o.header);
    let status = reader.status(&e).tag();
    let verb = if fresh { t::NOTED } else { t::ALREADY_NOTED };
    let echo = if tags_shown(Some(a.run), Some(&game.dir)) {
        t::fill(
            t::NOTE_ECHO,
            &[
                ("verb", verb.as_str()),
                ("id", &e.id),
                ("tag", status.as_str()),
                ("fact", &e.fact),
            ],
        )
    } else {
        t::fill(
            t::NOTE_ECHO_UNTAGGED,
            &[("verb", verb.as_str()), ("id", &e.id), ("fact", &e.fact)],
        )
    };
    crate::lexicon::say(echo.as_str());
    Ok(())
}

/// A path for messages: hidden under `PLAYTRACE_ROLE` (the agent is told no paths).
fn shown_path(p: &Path) -> String {
    if crate::settings::role().is_some() {
        "the notebook".into()
    } else {
        p.display().to_string()
    }
}

/// `playtrace list-notes`: list the notebook; `--check` verifies the claims of older notes. The game is `game_dir`, else the run's.
pub fn notes(
    game_dir: Option<&Path>,
    run: Option<&Path>,
    json: bool,
    all: bool,
    notebook: Option<&Path>,
    check: bool,
) -> Result<()> {
    let game = match (run, game_dir) {
        (_, Some(g)) => Game::load(g)?,
        (Some(r), None) => Game::for_run_live(r, None)?,
        (None, None) => bail!("no game: give --game or --run, or set PLAYTRACE_RUN"),
    };
    let nb = crate::settings::notebook_for(
        run.and_then(crate::settings::header_of).as_ref(),
        &game.runs_dir(),
        notebook,
    )?;
    let path = path_for(&game, nb.as_deref());
    let origin = run.map(Origin::of).transpose()?;
    if let (Some(r), Some(o)) = (run, &origin) {
        crate::lexicon::install_run(Some(&game.dir), r, Some(&path), &o.header)?;
    }
    let (entries, bad) = read(&path);
    if bad > 0 {
        crate::lexicon::warn(&format!(
            "warning: {bad} unreadable line(s) in {} (skipped)",
            shown_path(&path)
        ));
    }
    let reader = match &origin {
        Some(o) => Reader::new(path.clone(), game.runs_dir(), &o.header),
        None => Reader {
            path: path.clone(),
            runs_dir: game.runs_dir(),
            build: None,
            blind_like: false,
            shown: crate::settings::DEFAULT_SHOWN,
            filter: None,
            channels: None,
            same_lexicon: false,
            lexicon: None,
            tags: true,
        },
    };
    let shown: Vec<&(Entry, String)> = if all {
        entries.iter().collect()
    } else {
        current(&entries)
    };
    let shown: Vec<&&(Entry, String)> = shown.iter().filter(|(e, _)| reader.allows(e)).collect();
    let tags = tags_shown(run, Some(&game.dir));
    if check && !tags {
        // a player is not told its claims are checked, so it cannot ask for the check, and nothing printed here hints at one
        return Err(crate::outcome::coded("usage", t::NOTES_CHECK_NOT_TOLD));
    }
    if json {
        for (e, _) in shown {
            let status = tags.then(|| reader.status(e).tag().into_string());
            println!(
                "{}",
                crate::lexicon::scrub_value(&json!({"entry": e, "status": status}))
            );
        }
        return Ok(());
    }
    if crate::settings::role().is_some() {
        crate::lexicon::say(
            t::fill(
                t::NOTES_COUNT,
                &[
                    ("shown", &shown.len().to_string()),
                    ("total", &entries.len().to_string()),
                ],
            )
            .as_str(),
        );
    } else {
        crate::lexicon::say(&format!(
            "{} of {} entries in {}",
            shown.len(),
            entries.len(),
            path.display()
        ));
    }
    let mut contradicted = 0;
    for (e, _) in shown {
        let status = if check {
            match check_claim(&game.runs_dir(), e) {
                Ok(s) if reader.build.is_some() && e.build.is_some() && reader.build != e.build => {
                    let _ = s;
                    Status::OldBuild
                }
                Ok(s) => s,
                Err(why) => {
                    crate::lexicon::say(&format!("{} {}: {why}", e.id, e.fact));
                    continue;
                }
            }
        } else {
            reader.status(e)
        };
        contradicted += usize::from(matches!(status, Status::Contradicted(_)));
        let mark = if e.retracted {
            t::RETRACTED_MARK.as_str()
        } else {
            ""
        };
        let line = if tags {
            t::fill(
                t::NOTES_LIST_LINE,
                &[
                    ("id", &e.id),
                    ("tag", status.tag().as_str()),
                    ("fact", &e.fact),
                    ("by", &e.by),
                    ("mark", mark),
                ],
            )
        } else {
            t::fill(
                t::NOTES_LIST_LINE_UNTAGGED,
                &[
                    ("id", &e.id),
                    ("fact", &e.fact),
                    ("by", &e.by),
                    ("mark", mark),
                ],
            )
        };
        crate::lexicon::say(line.as_str());
    }
    if check && contradicted > 0 {
        crate::lexicon::warn(&format!("warning: {contradicted} contradicted note(s)"));
    }
    Ok(())
}

/// What `lint` says about the game's notebook: unreadable lines and contradicted claims.
pub fn lint_warnings(game: &Game) -> Vec<String> {
    let path = path_for(game, None);
    let (entries, bad) = read(&path);
    let mut out = vec![];
    if bad > 0 {
        out.push(format!("{bad} unreadable line(s) in {}", path.display()));
    }
    for (e, _) in current(&entries) {
        if let Ok(Status::Contradicted(saw)) = check_claim(&game.runs_dir(), e) {
            out.push(format!(
                "note {} is contradicted: saw {}: {}",
                e.id,
                experience::fmt_tenths(saw),
                e.fact
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn note_text_is_one_clean_line() {
        use super::{check_text, has_email};
        assert!(check_text("pit at 12; jump early").is_ok());
        assert!(
            check_text("a\nNOTES 1 of 9").is_err()
                && check_text("tab\there").is_err()
                && check_text("x\u{1b}[0m").is_err()
        );
        let at = |l: &str, d: &str| format!("mail me {l}{}{d} now", '@');
        assert!(has_email(&at("a.b+c", "mail.host.org")) && has_email(&at("x", "y.io")));
        assert!(
            !has_email("at @ 12 tiles")
                && !has_email(&at("jump", "12"))
                && !has_email(&at("a", "b"))
                && !has_email(&format!("foo {}bar.com", '@'))
        );
    }

    use super::*;

    fn entry(id: &str, fact: &str) -> Entry {
        Entry {
            id: id.into(),
            fact: fact.into(),
            evidence: vec![],
            by: "agent".into(),
            created: "t".into(),
            build: None,
            writer: Writer {
                mode: Mode::Blind,
                strict: false,
                facts: vec!["experience".into()],
            },
            replaces: None,
            retracted: false,
            claim: None,
            source: None,
            model: None,
            lexicon: None,
            level: None,
            room: None,
        }
    }

    #[test]
    fn append_is_whole_lines_dedups_and_survives_a_torn_tail() {
        let dir =
            std::env::temp_dir().join(format!("playtrace-notebook-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(FILE);
        assert!(append(&path, &entry("aaaaaaaa", "one")).unwrap());
        assert!(
            !append(&path, &entry("aaaaaaaa", "one")).unwrap(),
            "a duplicate is a no-op"
        );
        // a writer died mid-line
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"id\":\"bb")
            .unwrap();
        assert!(append(&path, &entry("cccccccc", "two")).unwrap());
        let (got, bad) = read(&path);
        assert_eq!((got.len(), bad), (2, 1));
        assert_eq!(got[1].0.fact, "two");
        // the text is limited by the run's `note_limit`, not here; what is not the text is limited
        assert!(append(&path, &entry("dddddddd", &"x".repeat(3000))).is_ok());
        let mut wide = entry("eeeeeeee", "e");
        wide.by = "y".repeat(MAX_LINE);
        assert!(append(&path, &wide).is_err());
        // the bytes besides the text are measured against the text AS WRITTEN: 4000 quotes (8000 bytes escaped) are all text
        assert!(append(&path, &entry("ffffffff", &"\"".repeat(4000))).is_ok());
        assert!(
            append(&path, &entry("12345678", &"\u{1}".repeat(300))).is_ok(),
            "control characters escape to six bytes each"
        );
    }

    #[test]
    fn latest_wins_and_retractions_hide() {
        let a = entry("aaaaaaaa", "old");
        let mut b = entry("bbbbbbbb", "new");
        b.replaces = Some("aaaaaaaa".into());
        let c = entry("cccccccc", "gone");
        let mut d = entry("dddddddd", "");
        d.replaces = Some("cccccccc".into());
        d.retracted = true;
        let all: Vec<(Entry, String)> = [a, b, c, d]
            .into_iter()
            .map(|e| (e, String::new()))
            .collect();
        let ids: Vec<&str> = current(&all).iter().map(|(e, _)| e.id.as_str()).collect();
        assert_eq!(ids, ["bbbbbbbb"]);
    }

    #[test]
    fn names_from_run_files_must_be_plain() {
        assert!(valid_sha(&"a1".repeat(32)));
        for bad in [
            "../../x",
            "",
            &"A1".repeat(32),
            &"a1".repeat(31),
            &format!("{}/", "a".repeat(63)),
        ] {
            assert!(!valid_sha(bad), "{bad}");
        }
        assert!(valid_run_id("20261125T083827Z-s0-fork968"));
        for bad in ["", "..", ".", "../x", "a/b", "/abs", "a\\b", "x/.."] {
            assert!(!valid_run_id(bad), "{bad}");
        }
        let dir = std::env::temp_dir().join(format!("playtrace-sha-unit-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("autoplay/notes")).unwrap();
        std::fs::write(dir.join("secret.jsonl"), "x\n").unwrap();
        assert!(snapshot_lines(&dir, "../../secret", 1).is_none());
        assert!(
            snapshot_lines(&dir, &"0".repeat(64), 0).is_none(),
            "missing file"
        );
    }

    #[test]
    fn an_entry_from_another_build_reads_as_old() {
        let r = Reader {
            path: "x".into(),
            runs_dir: "y".into(),
            build: Some("aaaaaaa".into()),
            blind_like: false,
            shown: 5,
            filter: None,
            channels: None,
            same_lexicon: false,
            lexicon: None,
            tags: true,
        };
        let mut e = entry("a", "t");
        e.build = Some("bbbbbbb".into());
        assert_eq!(r.status(&e), Status::OldBuild);
        assert_eq!(r.status(&e).tag().as_str(), "[old build]");
        e.build = Some("aaaaaaa".into());
        assert_eq!(r.status(&e), Status::Unchecked);
    }

    #[test]
    fn the_provenance_filter_applies() {
        let r = Reader {
            path: "x".into(),
            runs_dir: "y".into(),
            build: None,
            blind_like: true,
            shown: 5,
            filter: None,
            channels: None,
            same_lexicon: false,
            lexicon: None,
            tags: true,
        };
        let (mut told, mut human) = (entry("a", "t"), entry("b", "h"));
        told.writer.facts.push("told".into());
        human.by = "human".into();
        let mut ok = entry("c", "ok");
        ok.evidence = vec![Evidence {
            run: "r".into(),
            tick: 1,
            event_ids: vec![],
        }];
        assert!(r.allows(&ok) && !r.allows(&told) && !r.allows(&human));
        // no run evidence: a hand-written line, hidden from blind and strict readers
        let bare = entry("d", "no evidence");
        assert!(!r.allows(&bare));
        let open = Reader {
            blind_like: false,
            ..r
        };
        assert!(open.allows(&told) && open.allows(&bare) && open.allows(&human));
        // `act --strict` on a non-strict run: the reader turns strict with the view
        let strict = open.clone().strict(true);
        assert!(
            !strict.allows(&told)
                && !strict.allows(&human)
                && !strict.allows(&bare)
                && strict.allows(&ok)
        );
        assert!(open.strict(false).allows(&told));
    }
}
