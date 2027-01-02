//! The canonical run export, and `run_sha256` computed from the same bytes.
//!
//! Five files, always in this order (the order the sha uses):
//! `header.json`, `inputs.jsonl`, `trace.jsonl`, `hashes.jsonl`, `steps.jsonl`. Each is written in key
//! order: inputs by tick, events by tick and ordinal, hashes by tick, steps by sequence. The first four use
//! the record types and line format of the run directory (`InputRecord`, `TraceRecord`, `HashRecord`), so the
//! replay verifier and the other readers accept them unchanged. `steps.jsonl` is new: it holds the call
//! boundaries the older files lack (`seq`, `action`, `tick_before`, `tick_after`; no step ID, no wall times,
//! no observation text). The export holds the whole run, inherited rows of a fork included, so it replays
//! from tick 0; the counts, not the export, restrict themselves to played steps.
//!
//! `trace.jsonl` is the header line, then the events in tick and ordinal order. An event row carries `tick`,
//! `kind`, `span`, `data` and, when the adapter reported any, `sources`; `t_ms` is derived from the header's
//! tick rate. Game events and the core rows `act`, `decision`, `goal` are stored alike, and a kind name is
//! turned back into `EventKind::Core` exactly as reading today's file does. `run_end` is never stored: a
//! CLOSED run's export ends with a `run_end` derived from `runs.closed`, `end_reason` and `tick` (message
//! and attempted step null; the store's `adapter_failed` is written as the file format's `adapter_error`).
//! An open run's export has none.
//!
//! `header.json` duplicates line 1 of `trace.jsonl` on purpose: readers of a run directory look for the
//! header in `trace.jsonl`, and the export keeps a file of its own for it as well.
//!
//! **The projection.** `project_run` rewrites a run directory's `inputs.jsonl`, `trace.jsonl` and
//! `hashes.jsonl` from the same `RunExport` (the same bytes as `gruesight export`), and `wall.jsonl` from the
//! steps' wall times. `wall.jsonl` is not part of the export or the sha: one line per input, stamped with
//! its step's wall interval and invocation, for the steps that have wall times (a fork's inherited steps
//! have none). Nothing else in the directory is touched.
//!
//! **Format 2.** `gruesight export` also writes what `record_export.rs` reads: who played, what they were
//! shown, what was refused, and `export.json` with each file's hash. The five files above and `run_sha256`
//! are as they were, and the projection does not write the rest.
//!
//! **`run_sha256`** is the sha256 of, for each of the five files in order: the file name, `\n`, the file's
//! length in decimal, `\n`, then the file's bytes. The name and length keep two different splits of the same
//! bytes from colliding. Anyone can recompute it from the written files with that rule.
//! `RunExport` computes the sha from the very buffers `write_to` writes, so the two cannot differ.

use anyhow::{Context, Result, bail, ensure};
use rusqlite::Connection;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::Path;

use super::runs::read_run;
use crate::protocol::{
    CoreKind, EventKind, HashRecord, Header, InputRecord, RunEndData, Sources, TraceEvent,
    TraceRecord, WallStamp,
};
use crate::run::{HASHES, INPUTS, Invocation, TRACE, WALL};

pub const HEADER_FILE: &str = "header.json";
pub const STEPS_FILE: &str = "steps.jsonl";
/// The export's files in hash order.
#[cfg(test)] // only the tests check the order
pub const FILE_ORDER: [&str; 5] = [HEADER_FILE, INPUTS, TRACE, HASHES, STEPS_FILE];

/// One line of `steps.jsonl`.
#[derive(Debug, Serialize)]
struct StepRecord {
    seq: u64,
    action: String,
    tick_before: u64,
    tick_after: u64,
}

/// A run's export, in memory: the five files and their sha.
#[derive(Debug, Clone, PartialEq)]
pub struct RunExport {
    /// `(file name, bytes)` in `FILE_ORDER`.
    pub files: Vec<(&'static str, Vec<u8>)>,
    pub run_sha256: String,
}

impl RunExport {
    fn new(files: Vec<(&'static str, Vec<u8>)>) -> RunExport {
        let mut h = Sha256::new();
        for (name, bytes) in &files {
            h.update(name.as_bytes());
            h.update(b"\n");
            h.update(bytes.len().to_string().as_bytes());
            h.update(b"\n");
            h.update(bytes);
        }
        RunExport {
            files,
            run_sha256: h.finalize().iter().map(|b| format!("{b:02x}")).collect(),
        }
    }

    /// Write the files into `dir` (created if missing). An existing file is never overwritten.
    /// The run directory's projection calls this too.
    pub fn write_to(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        for (name, _) in &self.files {
            ensure!(
                !dir.join(name).exists(),
                "{} already exists; export into an empty folder",
                dir.join(name).display()
            );
        }
        for (name, bytes) in &self.files {
            let path = dir.join(name);
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .with_context(|| format!("creating {}", path.display()))?;
            f.write_all(bytes)
                .with_context(|| format!("writing {}", path.display()))?;
        }
        Ok(())
    }
}

/// `gruesight export`: write the run's export into `out` and return `run_sha256`.
/// Refuses a target inside a git work tree (a run export is data, not something to commit by accident).
pub fn export_run(c: &Connection, run: &str, out: &Path) -> Result<String> {
    if let Some(root) = git_work_tree_of(out)? {
        bail!(
            "refusing to export into {}: it is inside the git work tree {}",
            out.display(),
            root.display()
        );
    }
    let tx = c.unchecked_transaction()?;
    let mut export = read_export_in(&tx, run)?;
    export.files.extend(super::record_export::files(&tx, run)?);
    let manifest = super::record_export::manifest(&tx, run, &export.run_sha256, &export.files)?;
    export
        .files
        .push((super::record_export::MANIFEST, manifest));
    drop(tx);
    export.write_to(out)?;
    Ok(export.run_sha256)
}

/// Whether `dir` holds a `.git` entry that may mark a repository or a linked work tree. Only a real directory that is listed and found
/// empty does not (some cloud sandboxes mount one at `/tmp`); a marker that cannot be inspected counts.
pub(crate) fn has_git_marker(dir: &Path) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    let git = dir.join(".git");
    match git.symlink_metadata() {
        Ok(m) => !(m.is_dir() && std::fs::read_dir(&git).is_ok_and(|mut d| d.next().is_none())),
        Err(e) => !matches!(e.kind(), NotFound | NotADirectory),
    }
}

/// The nearest ancestor of `dir` (itself included) holding a `.git` marker ([`has_git_marker`]).
/// `dir` need not exist. No `git` subprocess.
fn git_work_tree_of(dir: &Path) -> Result<Option<std::path::PathBuf>> {
    let real = super::realpath(&std::env::current_dir()?.join(dir))?;
    Ok(real
        .ancestors()
        .find(|a| has_git_marker(a))
        .map(Path::to_path_buf))
}

/// The run's export, read in one read transaction of its own.
#[cfg(test)] // the commands read the export inside their own transaction (`read_export_in`)
pub fn read_export(c: &Connection, run: &str) -> Result<RunExport> {
    let tx = c.unchecked_transaction()?;
    read_export_in(&tx, run)
}

/// `read_export` inside a transaction the caller already holds.
pub(super) fn read_export_in(c: &Connection, run: &str) -> Result<RunExport> {
    let r = read_run(c, run)?.with_context(|| format!("no such run {run}"))?;
    let header_json: String =
        c.query_row("SELECT header_json FROM runs WHERE id = ?1", [run], |x| {
            x.get(0)
        })?;
    let header: Header = serde_json::from_str(&header_json)
        .with_context(|| format!("run {run}: header_json is not a run header"))?;
    ensure!(
        header.tick_rate > 0,
        "run {run}: the header's tick_rate is 0, so no event time can be derived"
    );

    let mut header_file = serde_json::to_vec(&header)?;
    header_file.push(b'\n');

    // Inputs must tile [0, run tick): a replay from tick 0 needs every tick covered.
    let mut inputs = vec![];
    let mut at = 0u64;
    let mut stmt = c.prepare(
        "SELECT start_tick, ticks, buttons_json FROM inputs WHERE run_id = ?1 ORDER BY start_tick",
    )?;
    for row in stmt.query_map([run], |x| {
        Ok((
            x.get::<_, u64>(0)?,
            x.get::<_, u64>(1)?,
            x.get::<_, String>(2)?,
        ))
    })? {
        let (start, ticks, buttons) = row?;
        ensure!(
            start == at,
            "run {run}: inputs jump from tick {at} to {start}; the run cannot be replayed from tick 0"
        );
        let buttons: Vec<String> = serde_json::from_str(&buttons).with_context(|| {
            format!("run {run}: buttons at tick {start} are not a list of names")
        })?;
        inputs.push(InputRecord {
            buttons,
            frames: u32::try_from(ticks)
                .with_context(|| format!("run {run}: input at tick {start} has {ticks} ticks"))?,
        });
        at += ticks;
    }
    ensure!(
        at == r.tick,
        "run {run}: inputs cover {at} ticks but the run is at tick {}",
        r.tick
    );

    let mut trace = vec![TraceRecord::Header(header.clone())];
    let t_ms = |tick: u64| tick * 1000 / u64::from(header.tick_rate);
    let mut stmt = c.prepare("SELECT tick, kind, span, data_json, sources_json FROM events WHERE run_id = ?1 ORDER BY tick, ordinal")?;
    for row in stmt.query_map([run], |x| {
        Ok((
            x.get::<_, u64>(0)?,
            x.get::<_, String>(1)?,
            x.get::<_, Option<String>>(2)?,
            x.get::<_, String>(3)?,
            x.get::<_, Option<String>>(4)?,
        ))
    })? {
        let (tick, kind, span, data, sources) = row?;
        let kind = serde_json::from_value::<EventKind>(serde_json::Value::String(kind))?;
        ensure!(
            kind != EventKind::Core(CoreKind::RunEnd),
            "run {run}: a run_end is stored as an event at tick {tick}; the run's end is derived, never stored"
        );
        trace.push(TraceRecord::Event(TraceEvent {
            tick,
            t_ms: t_ms(tick),
            kind,
            span,
            data: serde_json::from_str(&data)
                .with_context(|| format!("run {run}: event data at tick {tick} is not JSON"))?,
            sources: sources
                .map(|s| serde_json::from_str::<Sources>(&s))
                .transpose()
                .with_context(|| {
                    format!(
                        "run {run}: event sources at tick {tick} are not a map of field to source"
                    )
                })?,
        }));
    }
    if let Some(reason) = r.end_reason {
        let data = RunEndData {
            reason: reason.for_file(),
            message: None,
            attempted: None,
        };
        trace.push(TraceRecord::Event(TraceEvent {
            tick: r.tick,
            t_ms: t_ms(r.tick),
            kind: EventKind::Core(CoreKind::RunEnd),
            span: None,
            data: serde_json::to_value(data)?,
            sources: None,
        }));
    }

    let mut hashes = vec![];
    let mut stmt = c.prepare("SELECT tick, hash FROM hashes WHERE run_id = ?1 ORDER BY tick")?;
    for row in stmt.query_map([run], |x| {
        Ok(HashRecord {
            tick: x.get(0)?,
            hash: x.get(1)?,
        })
    })? {
        hashes.push(row?);
    }

    let mut steps = vec![];
    let mut stmt = c.prepare(
        "SELECT seq, action, tick_before, tick_after FROM steps WHERE run_id = ?1 ORDER BY seq",
    )?;
    for row in stmt.query_map([run], |x| {
        Ok(StepRecord {
            seq: x.get(0)?,
            action: x.get(1)?,
            tick_before: x.get(2)?,
            tick_after: x.get(3)?,
        })
    })? {
        steps.push(row?);
    }

    Ok(RunExport::new(vec![
        (HEADER_FILE, header_file),
        (INPUTS, jsonl(&inputs)?),
        (TRACE, jsonl(&trace)?),
        (HASHES, jsonl(&hashes)?),
        (STEPS_FILE, jsonl(&steps)?),
    ]))
}

/// Rewrite `dir`'s `inputs.jsonl`, `trace.jsonl`, `hashes.jsonl` and `wall.jsonl` whole from the database.
/// Each file is written to a temporary file in `dir` and renamed over the old one, so a reader sees the whole
/// old file or the whole new one; all temporary files are written before the first rename. The three export
/// files are byte-identical to `gruesight export`'s. A run with no wall times has no `wall.jsonl`: an old
/// one is removed. Every other file in `dir` is left alone.
pub fn project_run(c: &Connection, run: &str, dir: &Path) -> Result<()> {
    let tx = c.unchecked_transaction()?;
    let export = read_export_in(&tx, run)?;
    let wall = wall_lines(&tx, run)?;
    drop(tx);
    let mut files: Vec<(&str, &[u8])> = export
        .files
        .iter()
        .filter(|(n, _)| [INPUTS, TRACE, HASHES].contains(n))
        .map(|(n, b)| (*n, b.as_slice()))
        .collect();
    if !wall.is_empty() {
        files.push((WALL, &wall));
    }
    let tmp = |name: &str| dir.join(format!(".{name}.tmp-{}", std::process::id()));
    remove_stale_temporaries(dir);
    let result = (|| -> Result<()> {
        for (name, bytes) in &files {
            std::fs::write(tmp(name), bytes)
                .with_context(|| format!("writing {}", tmp(name).display()))?;
        }
        for (name, _) in &files {
            std::fs::rename(tmp(name), dir.join(name))
                .with_context(|| format!("replacing {}", dir.join(name).display()))?;
        }
        if wall.is_empty() {
            match std::fs::remove_file(dir.join(WALL)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(e)
                        .with_context(|| format!("removing {}", dir.join(WALL).display()));
                }
                _ => {}
            }
        }
        Ok(())
    })();
    if result.is_err() {
        for (name, _) in &files {
            let _ = std::fs::remove_file(tmp(name));
        }
    }
    result
}

/// Temporary files a killed rebuild left behind (`.<name>.tmp-<pid>`): the projection owns that pattern.
fn remove_stale_temporaries(dir: &Path) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name();
        if name
            .to_str()
            .is_some_and(|n| n.starts_with('.') && n.contains(".tmp-"))
        {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// `wall.jsonl` as `Run::step_until` writes it: one `WallStamp` per input, in tick order.
fn wall_lines(c: &Connection, run: &str) -> Result<Vec<u8>> {
    let mut stamps = vec![];
    let mut stmt = c.prepare(
        "SELECT i.start_tick, i.ticks, s.wall_start, s.wall_end, s.invocation_json FROM inputs i
         JOIN steps s ON s.run_id = i.run_id AND s.seq = i.step_seq
         WHERE i.run_id = ?1 AND s.wall_start IS NOT NULL AND s.wall_end IS NOT NULL ORDER BY i.start_tick",
    )?;
    for row in stmt.query_map([run], |x| {
        Ok((
            x.get::<_, u64>(0)?,
            x.get::<_, u32>(1)?,
            x.get::<_, String>(2)?,
            x.get::<_, String>(3)?,
            x.get::<_, Option<String>>(4)?,
        ))
    })? {
        let (tick, frames, wall_start, wall_end, invocation) = row?;
        let inv: Invocation = invocation
            .map(|j| serde_json::from_str(&j))
            .transpose()
            .with_context(|| {
                format!("run {run}: the invocation of the step at tick {tick} is not an invocation")
            })?
            .unwrap_or_default();
        stamps.push(WallStamp {
            tick,
            frames,
            wall_start,
            wall_end,
            command: inv.command,
            agent_session: inv.agent_session,
        });
    }
    jsonl(&stamps)
}

/// One compact JSON line per record, the format `run::append` writes.
fn jsonl<T: Serialize>(rows: &[T]) -> Result<Vec<u8>> {
    let mut buf = vec![];
    for r in rows {
        serde_json::to_writer(&mut buf, r)?;
        buf.push(b'\n');
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::super::commit::{EventRow, InputRow, StepOutcome, StepWall, close_run, commit_step};
    use super::super::counts::run_counts;
    use super::super::runs::{EndReason, NewRun};
    use super::super::testkit::{HEADER, ev, new_run, open_tmp};
    use super::*;
    use crate::protocol::{CoreKind, RunEndData, WallStamp};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A small closed run: two steps, two inputs in the first, events, hashes, a death at tick 7.
    fn sample(c: &mut Connection) -> String {
        let run = new_run(
            c,
            NewRun {
                transport: "mcp".into(),
                ..NewRun::default()
            },
        );
        let wall = || StepWall::new("2026-11-30T10:00:00.000Z", "2026-11-30T10:00:00.250Z");
        let o1 = StepOutcome {
            inputs: vec![
                InputRow {
                    start_tick: 0,
                    ticks: 4,
                    buttons: r#"["right"]"#.into(),
                },
                InputRow {
                    start_tick: 4,
                    ticks: 3,
                    buttons: "[]".into(),
                },
            ],
            events: vec![
                EventRow {
                    tick: 0,
                    kind: "area".into(),
                    standard_kind: Some("scene".into()),
                    span: Some("phase:a".into()),
                    data: r#"{"place":"start"}"#.into(),
                    sources: None,
                },
                EventRow {
                    tick: 2,
                    kind: "coin".into(),
                    standard_kind: None,
                    span: None,
                    data: r#"{"z":1,"a":[1,2]}"#.into(),
                    sources: None,
                },
                EventRow {
                    tick: 7,
                    kind: "fall".into(),
                    standard_kind: Some("fail".into()),
                    span: None,
                    data: "{}".into(),
                    sources: None,
                },
            ],
            hashes: vec![(0, "h0".into()), (6, "h6".into())],
            tick_after: 7,
            text: "you died".into(),
            dropped_inputs: 1,
            skills: vec![],
        };
        commit_step(c, &run, 0, "tap right; wait 3; tap left", wall(), o1).unwrap();
        let o2 = StepOutcome {
            inputs: vec![InputRow {
                start_tick: 7,
                ticks: 2,
                buttons: r#"["left","a"]"#.into(),
            }],
            events: vec![ev(8, None)],
            hashes: vec![(9, "h9".into())],
            tick_after: 9,
            text: "again".into(),
            dropped_inputs: 0,
            skills: vec![],
        };
        commit_step(c, &run, 1, "hold left 2", wall(), o2).unwrap();
        close_run(c, &run, EndReason::Quit).unwrap();
        run
    }

    fn text(e: &RunExport, name: &str) -> String {
        String::from_utf8(e.files.iter().find(|f| f.0 == name).unwrap().1.clone()).unwrap()
    }

    #[test]
    fn export_bytes_are_pinned() {
        let (_d, mut c) = open_tmp();
        let run = sample(&mut c);
        let e = read_export(&c, &run).unwrap();
        assert_eq!(e.files.iter().map(|f| f.0).collect::<Vec<_>>(), FILE_ORDER);
        assert_eq!(
            text(&e, INPUTS),
            "{\"buttons\":[\"right\"],\"frames\":4}\n{\"buttons\":[],\"frames\":3}\n{\"buttons\":[\"left\",\"a\"],\"frames\":2}\n"
        );
        assert_eq!(
            text(&e, HASHES),
            "{\"tick\":0,\"hash\":\"h0\"}\n{\"tick\":6,\"hash\":\"h6\"}\n{\"tick\":9,\"hash\":\"h9\"}\n"
        );
        assert_eq!(
            text(&e, STEPS_FILE),
            "{\"seq\":1,\"action\":\"tap right; wait 3; tap left\",\"tick_before\":0,\"tick_after\":7}\n{\"seq\":2,\"action\":\"hold left 2\",\"tick_before\":7,\"tick_after\":9}\n"
        );
        let trace = text(&e, TRACE);
        let lines: Vec<&str> = trace.lines().collect();
        assert_eq!(lines.len(), 6, "header, four events, the derived run_end");
        assert!(
            lines[0].starts_with(r#"{"type":"header","protocol":"gruesight/1""#),
            "{}",
            lines[0]
        );
        assert_eq!(
            lines[1],
            r#"{"type":"event","tick":0,"t_ms":0,"kind":"area","span":"phase:a","data":{"place":"start"}}"#
        );
        assert_eq!(
            lines[2],
            r#"{"type":"event","tick":2,"t_ms":33,"kind":"coin","span":null,"data":{"a":[1,2],"z":1}}"#
        );
        assert_eq!(
            lines[3],
            r#"{"type":"event","tick":7,"t_ms":116,"kind":"fall","span":null,"data":{}}"#
        );
        // The run was closed with `quit` at tick 9: the export ends with the run_end derived from the run row.
        assert_eq!(
            lines[5],
            r#"{"type":"event","tick":9,"t_ms":150,"kind":"run_end","span":null,"data":{"attempted":null,"message":null,"reason":"quit"}}"#
        );
        assert_eq!(
            text(&e, HEADER_FILE),
            format!(
                "{}\n",
                serde_json::to_string(&serde_json::from_str::<Header>(HEADER).unwrap()).unwrap()
            )
        );
        assert_eq!(e.run_sha256.len(), 64);
    }

    #[test]
    fn export_files_are_read_by_the_run_readers() {
        let (d, mut c) = open_tmp();
        let run = sample(&mut c);
        let out = d.path().join("out");
        export_run(&c, &run, &out).unwrap();
        let inputs: Vec<InputRecord> = crate::run::read_jsonl(&out.join(INPUTS)).unwrap();
        let hashes: Vec<HashRecord> = crate::run::read_jsonl(&out.join(HASHES)).unwrap();
        let trace: Vec<TraceRecord> = crate::run::read_jsonl(&out.join(TRACE)).unwrap();
        assert_eq!(inputs.iter().map(|i| u64::from(i.frames)).sum::<u64>(), 9);
        assert_eq!(hashes.last().unwrap().tick, 9);
        assert!(
            matches!(trace.first(), Some(TraceRecord::Header(h)) if h.game == "g" && h.tick_rate == 60)
        );
        assert!(
            matches!(&trace[3], TraceRecord::Event(e) if e.kind == EventKind::Game("fall".into()))
        );
    }

    #[test]
    fn counts_and_sha_match_export() {
        let (d, mut c) = open_tmp();
        let run = sample(&mut c);
        let counts = run_counts(&c, &run).unwrap();
        let out = d.path().join("out");
        let printed = export_run(&c, &run, &out).unwrap();
        assert_eq!(counts.run_sha256, printed);

        // The sha is recomputable from the written files alone, by the documented rule.
        let mut h = Sha256::new();
        for name in FILE_ORDER {
            let bytes = std::fs::read(out.join(name)).unwrap();
            h.update(format!("{name}\n{}\n", bytes.len()).as_bytes());
            h.update(&bytes);
        }
        assert_eq!(
            h.finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            counts.run_sha256
        );

        // Counts equal a count over the written files.
        let steps = std::fs::read_to_string(out.join(STEPS_FILE)).unwrap();
        let ticks: u64 = crate::run::read_jsonl::<InputRecord>(&out.join(INPUTS))
            .unwrap()
            .iter()
            .map(|i| u64::from(i.frames))
            .sum();
        let deaths = crate::run::read_jsonl::<TraceRecord>(&out.join(TRACE))
            .unwrap()
            .iter()
            .filter(
                |r| matches!(r, TraceRecord::Event(e) if e.kind == EventKind::Game("fall".into())),
            )
            .count();
        assert_eq!(
            (counts.steps, counts.ticks, counts.deaths),
            (steps.lines().count() as u64, ticks, deaths as u64)
        );

        // Exporting again gives the same bytes; dropped inputs and wall times are not part of them.
        assert_eq!(
            read_export(&c, &run).unwrap(),
            read_export(&c, &run).unwrap()
        );
        assert!(!steps.contains("dropped") && !steps.contains("wall"));
    }

    #[test]
    fn file_boundaries_enter_the_hash() {
        // The same bytes split differently, or the same split under other names, give another sha.
        let a = RunExport::new(vec![("a", b"xy".to_vec()), ("b", b"z".to_vec())]);
        let b = RunExport::new(vec![("a", b"x".to_vec()), ("b", b"yz".to_vec())]);
        let c = RunExport::new(vec![("a", b"xy".to_vec()), ("c", b"z".to_vec())]);
        assert!(a.run_sha256 != b.run_sha256 && a.run_sha256 != c.run_sha256);
    }

    #[test]
    fn export_refuses_a_git_work_tree_and_an_existing_export() {
        let (d, mut c) = open_tmp();
        let run = sample(&mut c);
        let repo = d.path().join("repo");
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        // A .git directory.
        std::fs::create_dir(repo.join(".git")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        for target in [repo.join("sub/out"), repo.clone(), repo.join("sub")] {
            let e = export_run(&c, &run, &target).unwrap_err().to_string();
            assert!(e.contains("git work tree"), "{e}");
            assert!(!target.join(INPUTS).exists());
        }
        // A .git file (a linked work tree), reached through a symlink.
        let wt = d.path().join("wt");
        std::fs::create_dir(&wt).unwrap();
        std::fs::write(wt.join(".git"), "gitdir: elsewhere\n").unwrap();
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&wt, &link).unwrap();
        assert!(
            export_run(&c, &run, &link.join("out"))
                .unwrap_err()
                .to_string()
                .contains("git work tree")
        );
        // An empty .git directory above the target is not a repository.
        std::fs::create_dir_all(d.path().join("sandbox/.git")).unwrap();
        export_run(&c, &run, &d.path().join("sandbox/out")).unwrap();
        // Outside any work tree it works once, and never overwrites.
        let out = d.path().join("plain/out");
        export_run(&c, &run, &out).unwrap();
        let e = export_run(&c, &run, &out).unwrap_err().to_string();
        assert!(e.contains("already exists"), "{e}");
        assert!(
            export_run(&c, &"0".repeat(32), &d.path().join("none"))
                .unwrap_err()
                .to_string()
                .contains("no such run")
        );
    }

    #[test]
    fn export_of_a_fork_holds_everything_to_replay_from_tick_zero() {
        let (_d, mut c) = open_tmp();
        let parent = sample(&mut c);
        let run = new_run(
            &mut c,
            NewRun {
                parent_run: Some(parent),
                parent_tick: Some(9),
                fork_seq: 2,
                ..NewRun::default()
            },
        );
        c.execute_batch(&format!(
            "INSERT INTO steps (run_id, seq, action, tick_before, tick_after) VALUES ('{run}', 1, 'a', 0, 7), ('{run}', 2, 'b', 7, 9);
             INSERT INTO inputs VALUES ('{run}', 0, 7, '[]', 1), ('{run}', 7, 2, '[]', 2);
             UPDATE runs SET head_seq = 2, tick = 9 WHERE id = '{run}';"
        ))
        .unwrap();
        super::super::testkit::step(&mut c, &run, 2, 9, 3, vec![]);
        close_run(&mut c, &run, EndReason::ClosedByHarness).unwrap();
        let e = read_export(&c, &run).unwrap();
        assert_eq!(text(&e, INPUTS).lines().count(), 3);
        assert_eq!(text(&e, STEPS_FILE).lines().count(), 3);
        let n = run_counts(&c, &run).unwrap();
        assert_eq!((n.steps, n.ticks), (1, 3));
    }

    #[test]
    fn export_refuses_a_run_that_cannot_replay() {
        let (_d, mut c) = open_tmp();
        let run = new_run(&mut c, NewRun::default());
        // An input at tick 5 with nothing before it (a human-run style row) leaves a gap from tick 0.
        c.execute("INSERT INTO inputs VALUES (?1, 5, 2, '[]', NULL)", [&run])
            .unwrap();
        c.execute("UPDATE runs SET tick = 7", []).unwrap();
        assert!(
            read_export(&c, &run)
                .unwrap_err()
                .to_string()
                .contains("cannot be replayed")
        );
        // A header that is not a run header is refused, not exported as is.
        let bad = super::super::runs::create_run(&mut c, &NewRun::default()).unwrap();
        assert!(
            read_export(&c, &bad)
                .unwrap_err()
                .to_string()
                .contains("not a run header")
        );
    }

    /// Rows holding every kind of trace line a run writes: game events with and without `sources`, the core rows
    /// `act` (with `until`, `tip`, `source`), `decision` and `goal`, in one tick.
    #[test]
    fn trace_round_trips_sources_and_core_rows() {
        let (_d, mut c) = open_tmp();
        let run = new_run(&mut c, NewRun::default());
        let row = |tick, kind: &str, data: &str, sources: Option<&str>| EventRow {
            tick,
            kind: kind.into(),
            standard_kind: None,
            span: None,
            data: data.into(),
            sources: sources.map(str::to_owned),
        };
        let sources = r#"{"place":"authored","hp":"derived"}"#;
        let o = StepOutcome {
            inputs: vec![InputRow {
                start_tick: 0,
                ticks: 5,
                buttons: r#"["right"]"#.into(),
            }],
            events: vec![
                row(0, "decision", r#"{"action":"step 5","policy":"p"}"#, None),
                row(0, "goal", r#"{"text":"go"}"#, None),
                row(
                    0,
                    "act",
                    r#"{"buttons":["right"],"frames":5,"source":"harness","tip":"t","until":"coin"}"#,
                    None,
                ),
                row(3, "area", r#"{"place":"x"}"#, Some(sources)),
                row(3, "coin", "{}", None),
                row(5, "check_failed", r#"{"why":"y"}"#, None),
            ],
            hashes: vec![(5, "h".into())],
            tick_after: 5,
            text: "t".into(),
            dropped_inputs: 0,
            skills: vec![],
        };
        commit_step(&mut c, &run, 0, "hold right 5", StepWall::new("a", "b"), o).unwrap();
        let e = read_export(&c, &run).unwrap();
        let records: Vec<TraceRecord> = text(&e, TRACE)
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let kinds: Vec<EventKind> = records
            .iter()
            .filter_map(|r| match r {
                TraceRecord::Event(e) => Some(e.kind.clone()),
                _ => None,
            })
            .collect();
        // Kind names come back as core kinds exactly as reading today's file does; append order within a tick is kept.
        assert_eq!(
            kinds,
            [
                EventKind::Core(CoreKind::Decision),
                EventKind::Core(CoreKind::Goal),
                EventKind::Core(CoreKind::Act),
                EventKind::Game("area".into()),
                EventKind::Game("coin".into()),
                EventKind::Core(CoreKind::CheckFailed)
            ]
        );
        // `sources` is written exactly when stored, and not as `null` otherwise.
        let trace_text = text(&e, TRACE);
        let lines: Vec<&str> = trace_text.lines().collect();
        assert!(
            lines[4].ends_with(
                r#""data":{"place":"x"},"sources":{"hp":"derived","place":"authored"}}"#
            ),
            "{}",
            lines[4]
        );
        assert_eq!(lines.iter().filter(|l| l.contains("sources")).count(), 1);
        assert_eq!(
            lines[3],
            r#"{"type":"event","tick":0,"t_ms":0,"kind":"act","span":null,"data":{"buttons":["right"],"frames":5,"source":"harness","tip":"t","until":"coin"}}"#
        );
        // Reading the export back and writing it again gives the same bytes.
        let again: String = records
            .iter()
            .map(|r| serde_json::to_string(r).unwrap() + "\n")
            .collect();
        assert_eq!(again, text(&e, TRACE));
    }

    #[test]
    fn closed_run_export_ends_with_run_end() {
        let (_d, mut c) = open_tmp();
        let cases = [
            (EndReason::GoalReached, "goal_reached"),
            (EndReason::Lost, "lost"),
            (EndReason::TickBudget, "tick_budget"),
            (EndReason::PlayerStuck, "player_stuck"),
            (EndReason::StepBudget, "step_budget"),
            (EndReason::Quit, "quit"),
            (EndReason::ClosedByHarness, "closed_by_harness"),
            (EndReason::AdapterFailed, "adapter_error"),
            (EndReason::TurnCap, "turn_cap"),
        ];
        for (reason, name) in cases {
            let run = new_run(&mut c, NewRun::default());
            super::super::testkit::step(&mut c, &run, 0, 0, 90, vec![ev(90, None)]);
            // Open: no run_end.
            assert!(!text(&read_export(&c, &run).unwrap(), TRACE).contains("run_end"));
            close_run(&mut c, &run, reason).unwrap();
            let trace = text(&read_export(&c, &run).unwrap(), TRACE);
            let last: TraceRecord = serde_json::from_str(trace.lines().last().unwrap()).unwrap();
            let TraceRecord::Event(e) = last else {
                panic!("last line is not an event")
            };
            assert_eq!(
                (e.kind, e.tick, e.t_ms),
                (EventKind::Core(CoreKind::RunEnd), 90, 1500),
                "{name}"
            );
            let data: RunEndData = serde_json::from_value(e.data).unwrap();
            assert_eq!(
                (
                    serde_json::to_value(data.reason).unwrap(),
                    data.message,
                    data.attempted
                ),
                (serde_json::json!(name), None, None)
            );
            assert_eq!(trace.matches("run_end").count(), 1, "{name}");
        }
        // The budget closes the run inside the step's own transaction; the export sees it the same way.
        let run = new_run(
            &mut c,
            NewRun {
                step_budget: Some(1),
                ..NewRun::default()
            },
        );
        super::super::testkit::step(&mut c, &run, 0, 0, 4, vec![]);
        assert!(
            text(&read_export(&c, &run).unwrap(), TRACE)
                .lines()
                .last()
                .unwrap()
                .contains(r#""reason":"step_budget""#)
        );
        // The trigger holds a closed run still: it cannot be reopened.
        c.execute(
            "UPDATE runs SET closed = 0, end_reason = NULL WHERE id = ?1",
            [&run],
        )
        .unwrap_err();
        // A run_end smuggled in as an event is refused on export, not written twice.
        let open = new_run(&mut c, NewRun::default());
        c.execute("INSERT INTO events (run_id, tick, ordinal, kind, data_json) VALUES (?1, 0, 0, 'run_end', '{}')", [&open]).unwrap();
        assert!(
            read_export(&c, &open)
                .unwrap_err()
                .to_string()
                .contains("never stored")
        );
    }

    #[test]
    fn export_refuses_a_zero_tick_rate() {
        let (_d, mut c) = open_tmp();
        let zero = HEADER.replace("\"tick_rate\":60", "\"tick_rate\":0");
        let run = super::super::runs::create_run(
            &mut c,
            &NewRun {
                header_json: zero,
                ..NewRun::default()
            },
        )
        .unwrap();
        assert!(
            read_export(&c, &run)
                .unwrap_err()
                .to_string()
                .contains("tick_rate")
        );
    }

    #[test]
    fn projection_rewrite_is_atomic_and_leaves_other_files() {
        let (d, mut c) = open_tmp();
        let run = sample(&mut c);
        let dir = d.path().join("run");
        std::fs::create_dir_all(dir.join("private")).unwrap();
        let others = [
            ("config.toml", "x = 1\n"),
            ("private/lexicon.toml", "l\n"),
            ("agent.jsonl", "{}\n"),
            ("run.id", "id\n"),
        ];
        for (n, t) in others {
            std::fs::write(dir.join(n), t).unwrap();
        }
        for n in [INPUTS, TRACE, HASHES, WALL] {
            std::fs::write(dir.join(n), "stale\n").unwrap();
        }
        // A reader that opened the old trace before the rewrite keeps reading the old, whole file.
        let old = std::fs::File::open(dir.join(TRACE)).unwrap();
        project_run(&c, &run, &dir).unwrap();
        assert_eq!(std::io::read_to_string(&old).unwrap(), "stale\n");

        let e = read_export(&c, &run).unwrap();
        for n in [INPUTS, TRACE, HASHES] {
            assert_eq!(
                std::fs::read_to_string(dir.join(n)).unwrap(),
                text(&e, n),
                "{n}"
            );
        }
        // wall.jsonl: one line per input, stamped with its step's wall times (the sample has no invocation).
        let wall: Vec<WallStamp> = crate::run::read_jsonl(&dir.join(WALL)).unwrap();
        assert_eq!(
            wall.iter()
                .map(|w| (w.tick, w.frames, w.command.is_some()))
                .collect::<Vec<_>>(),
            [(0, 4, false), (4, 3, false), (7, 2, false)]
        );
        assert!(
            wall.iter()
                .all(|w| w.wall_start.ends_with("00.000Z") && w.wall_end.ends_with("00.250Z"))
        );
        // Everything else is as it was, and no temporary file stays behind.
        for (n, t) in others {
            assert_eq!(std::fs::read_to_string(dir.join(n)).unwrap(), t, "{n}");
        }
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "agent.jsonl",
                "config.toml",
                "hashes.jsonl",
                "inputs.jsonl",
                "private",
                "run.id",
                "trace.jsonl",
                "wall.jsonl"
            ]
        );

        // A failed write replaces nothing: the third temporary file cannot be created (a directory is in its way),
        // so no rename has happened, and the temporary files already written are removed.
        let bad = d.path().join("bad");
        let blocker = bad.join(format!(".{HASHES}.tmp-{}", std::process::id()));
        std::fs::create_dir_all(&blocker).unwrap();
        std::fs::write(bad.join(INPUTS), "keep\n").unwrap();
        assert!(project_run(&c, &run, &bad).is_err());
        assert_eq!(std::fs::read_to_string(bad.join(INPUTS)).unwrap(), "keep\n");
        assert!(!bad.join(TRACE).exists());
        let mut left: Vec<String> = std::fs::read_dir(&bad)
            .unwrap()
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                format!(".{HASHES}.tmp-{}", std::process::id()),
                INPUTS.to_string()
            ]
        );

        // A run with no wall times has no wall.jsonl: an old one is removed.
        let fresh = new_run(&mut c, NewRun::default());
        project_run(&c, &fresh, &dir).unwrap();
        assert!(!dir.join(WALL).exists());
        assert_eq!(std::fs::read_to_string(dir.join(INPUTS)).unwrap(), "");
        assert!(dir.join("agent.jsonl").exists());
    }

    /// A run with zero steps projects to exactly what `gruesight new` writes today, on the mock game. The
    /// reference files come from the real writers (`Run::create`); the rows are read back from them.
    #[test]
    fn fresh_run_projection_equals_new() {
        let (d, mut c) = open_tmp();
        let game = super::super::real_run::game(&d.path().join("game"));
        let made = super::super::real_run::fresh(&game);
        let run = super::super::real_run::import(&mut c, &made, &[]);

        let out = d.path().join("projected");
        std::fs::create_dir(&out).unwrap();
        project_run(&c, &run, &out).unwrap();
        for n in [INPUTS, TRACE, HASHES] {
            assert_eq!(
                std::fs::read(out.join(n)).unwrap(),
                std::fs::read(made.join(n)).unwrap(),
                "{n}"
            );
        }
        // `new` writes no wall.jsonl, and neither does the projection of a run with no steps.
        assert!(!made.join(WALL).exists() && !out.join(WALL).exists());
        let trace = std::fs::read_to_string(out.join(TRACE)).unwrap();
        assert!(
            trace.lines().count() > 1,
            "the mock game has opening events"
        );
        assert_eq!(
            std::fs::read_to_string(out.join(HASHES))
                .unwrap()
                .lines()
                .count(),
            1,
            "the tick-0 hash"
        );
        assert_eq!(std::fs::read_to_string(out.join(INPUTS)).unwrap(), "");
    }

    /// The same, with steps: acts with `tip`/`until`, decision and goal rows, a step holding two inputs. The
    /// wall.jsonl of a run with one input per step comes back byte for byte too.
    #[test]
    fn projection_equals_the_files_a_played_run_wrote() {
        let (d, mut c) = open_tmp();
        let game = super::super::real_run::game(&d.path().join("game"));
        let made = super::super::real_run::played(&game);
        for (groups, with_wall) in [(vec![1, 1, 1, 1], true), (vec![1, 2, 1], false)] {
            let run = super::super::real_run::import(&mut c, &made, &groups);
            let out = d.path().join(format!("p{}", groups.len()));
            std::fs::create_dir(&out).unwrap();
            project_run(&c, &run, &out).unwrap();
            let mut names = vec![INPUTS, TRACE, HASHES];
            if with_wall {
                names.push(WALL);
            }
            for n in names {
                assert_eq!(
                    std::fs::read_to_string(out.join(n)).unwrap(),
                    std::fs::read_to_string(made.join(n)).unwrap(),
                    "{groups:?} {n}"
                );
            }
        }
        let trace = std::fs::read_to_string(made.join(TRACE)).unwrap();
        assert!(
            trace.contains(r#""kind":"decision""#)
                && trace.contains(r#""kind":"goal""#)
                && trace.contains(r#""until":"never""#)
                && trace.contains(r#""tip":"a tip""#)
        );
        assert!(
            std::fs::read_to_string(made.join(WALL))
                .unwrap()
                .contains("gruesight act two")
        );
    }

    #[test]
    fn run_store_touches_only_its_tables() {
        let (_d, mut c) = open_tmp();
        let run = sample(&mut c);
        let denied = Arc::new(AtomicUsize::new(0));
        let counter = denied.clone();
        // The layer's authorizer: the experiment tables are out of bounds, and so is attaching another database.
        c.authorizer(Some(move |ctx: rusqlite::hooks::AuthContext<'_>| {
            use rusqlite::hooks::{AuthAction, Authorization};
            let table = match ctx.action {
                AuthAction::Read { table_name, .. }
                | AuthAction::Insert { table_name }
                | AuthAction::Update { table_name, .. }
                | AuthAction::Delete { table_name } => Some(table_name),
                AuthAction::Attach { .. } => Some("<attach>"),
                _ => None,
            };
            if table.is_some_and(|t| {
                ["experiments", "experiment_runs", "seal_events", "<attach>"].contains(&t)
            }) {
                counter.fetch_add(1, Ordering::SeqCst);
                Authorization::Deny
            } else {
                Authorization::Allow
            }
        }))
        .unwrap();

        // The deliberate out-of-layer read must be denied, which proves the authorizer is live.
        let e = c
            .prepare("SELECT * FROM experiment_runs")
            .unwrap_err()
            .to_string();
        assert!(e.contains("prohibited"), "{e}");
        assert_eq!(denied.load(Ordering::SeqCst), 1);

        // Everything run_counts and export do stays inside the run store's tables.
        let counts = run_counts(&c, &run).unwrap();
        let sha = read_export(&c, &run).unwrap().run_sha256;
        assert_eq!(counts.run_sha256, sha);
        assert_eq!(
            denied.load(Ordering::SeqCst),
            1,
            "run_counts or export touched an experiment table"
        );
    }
}
