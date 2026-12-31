//! Notebooks as rows: `notebooks` and `notebook_entries`.
//!
//! The database is the source. A notebook's file holds the live generation's entries, one per line, and is written from
//! them after the commit (`crate::notebook`), so the first n entries hash like the file's first n lines (`sha256`): that is
//! the sha a ledger row records for the notebook a run started with (`nb_read`).

use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::path::Path;

use crate::notebook::sha_hex;

/// How the notebook file `path` is named in the database of `workspace` (both canonical): its path inside the workspace,
/// else its absolute path.
pub fn name_of(workspace: &Path, path: &Path) -> String {
    path.strip_prefix(workspace)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// `<game>/<name>` when the notebook lies in that experiment's folder.
fn experiment_of(name: &str) -> Option<String> {
    let mut p = name.strip_prefix("experiments/")?.splitn(3, '/');
    let (game, exp, _file) = (p.next()?, p.next()?, p.next()?);
    Some(format!("{game}/{exp}"))
}

/// The entries of one generation in order, each the file's line without its newline.
pub fn entries(c: &Connection, name: &str, generation: i64) -> Result<Vec<String>> {
    Ok(c.prepare(
        "SELECT entry_json FROM notebook_entries WHERE name = ?1 AND generation = ?2 ORDER BY seq",
    )?
    .query_map(params![name, generation], |r| r.get(0))?
    .collect::<rusqlite::Result<_>>()?)
}

/// The entries the last restart archived; none when the notebook was never restarted.
pub fn last_archived(c: &Connection, name: &str) -> Result<Vec<String>> {
    match c.query_row(
        "SELECT max(generation) FROM notebooks WHERE name = ?1",
        [name],
        |r| r.get::<_, Option<i64>>(0),
    )? {
        Some(g) if g > 0 => entries(c, name, g),
        _ => Ok(vec![]),
    }
}

/// The bytes of a notebook file that holds these entries.
pub fn bytes(entries: &[String]) -> String {
    entries.iter().flat_map(|e| [e.as_str(), "\n"]).collect()
}

/// Add entries to the live notebook; one whose id it already holds is skipped. Returns how many were added.
pub fn add(tx: &Transaction, name: &str, lines: &[String]) -> Result<usize> {
    tx.execute(
        "INSERT OR IGNORE INTO notebooks (name, generation, experiment) VALUES (?1, 0, ?2)",
        params![name, experiment_of(name)],
    )?;
    let mut n = 0;
    for l in lines {
        n += tx.execute(
            "INSERT INTO notebook_entries (name, generation, seq, entry_json) SELECT ?1, 0, (SELECT coalesce(max(seq), 0) + 1 FROM notebook_entries WHERE name = ?1 AND generation = 0), ?2
             WHERE NOT EXISTS (SELECT 1 FROM notebook_entries WHERE name = ?1 AND generation = 0 AND id = json_extract(?2, '$.id'))",
            params![name, l],
        )?;
    }
    Ok(n)
}

/// Move the live entries to a new generation, so the live notebook starts empty. `None` when it had none.
pub fn restart(tx: &Transaction, name: &str) -> Result<Option<i64>> {
    if entries(tx, name, 0)?.is_empty() {
        return Ok(None);
    }
    let g: i64 = tx.query_row(
        "SELECT max(generation) + 1 FROM notebooks WHERE name = ?1",
        [name],
        |r| r.get(0),
    )?;
    tx.execute("INSERT INTO notebooks (name, generation, experiment) SELECT name, ?2, experiment FROM notebooks WHERE name = ?1 AND generation = 0", params![name, g])?;
    tx.execute(
        "UPDATE notebook_entries SET generation = ?2 WHERE name = ?1 AND generation = 0",
        params![name, g],
    )?;
    Ok(Some(g))
}

/// The generation of the notebook whose first `n` entries hash to `sha`, if any.
pub fn find(c: &Connection, name: &str, n: usize, sha: &str) -> Result<Option<i64>> {
    ensure!(
        c.query_row(
            "SELECT 1 FROM notebooks WHERE name = ?1",
            [name],
            |_| Ok(())
        )
        .optional()?
        .is_some()
            || n == 0,
        "the database holds no notebook {name}"
    );
    if n == 0 {
        return Ok((sha == sha_hex(b"")).then_some(0));
    }
    let gens: Vec<i64> = c
        .prepare("SELECT generation FROM notebooks WHERE name = ?1 ORDER BY generation")?
        .query_map([name], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for g in gens {
        let e = entries(c, name, g)?;
        if e.len() >= n && sha_hex(bytes(&e[..n]).as_bytes()) == sha {
            return Ok(Some(g));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::super::testkit::open_tmp;
    use super::super::write_tx;
    use super::*;

    fn line(id: &str) -> String {
        format!(r#"{{"id":"{id}","fact":"f","by":"agent"}}"#)
    }

    #[test]
    fn a_restarted_notebook_keeps_its_old_entries_and_their_sha() {
        let (_d, mut c) = open_tmp();
        let name = "experiments/g/e/notebooks/a-c1.jsonl";
        write_tx(&mut c, |tx| {
            assert_eq!(
                add(tx, name, &[line("a"), line("b"), line("a")])?,
                2,
                "an id is stored once"
            );
            Ok(())
        })
        .unwrap();
        let one = sha_hex(format!("{}\n", line("a")).as_bytes());
        assert_eq!(find(&c, name, 1, &one).unwrap(), Some(0));
        assert_eq!(write_tx(&mut c, |tx| restart(tx, name)).unwrap(), Some(1));
        assert_eq!(
            write_tx(&mut c, |tx| restart(tx, name)).unwrap(),
            None,
            "an empty notebook is not archived"
        );
        write_tx(&mut c, |tx| add(tx, name, &[line("a")])).unwrap();
        assert_eq!(
            (
                entries(&c, name, 0).unwrap().len(),
                entries(&c, name, 1).unwrap().len()
            ),
            (1, 2)
        );
        let both = sha_hex(bytes(&[line("a"), line("b")]).as_bytes());
        assert_eq!(
            (
                find(&c, name, 2, &both).unwrap(),
                find(&c, name, 2, &one).unwrap(),
                find(&c, name, 0, &sha_hex(b"")).unwrap()
            ),
            (Some(1), None, Some(0))
        );
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM notebooks WHERE experiment = 'g/e'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            2
        );
        assert!(
            c.execute("DELETE FROM notebook_entries", []).is_err()
                && c.execute(
                    "UPDATE notebook_entries SET entry_json = '{\"id\":\"z\"}'",
                    []
                )
                .is_err()
        );
    }

    /// The rule `nb_read` rests on: stored and written back, a notebook is the same bytes.
    #[test]
    fn notebooks_survive_the_database_byte_for_byte() {
        let samples = [
            ("empty.jsonl", ""),
            (
                "basic.jsonl",
                concat!(
                    r#"{"id":"n1","fact":"spikes kill on walk","evidence":[{"run":"r1","tick":4,"event_ids":["e1"]}],"by":"agent","created":"2026-12-30T00:00:01Z","build":"abc123","writer":{"mode":"blind","strict":true,"facts":[]}}"#,
                    "\n",
                    r#"{"id":"n2","fact":"jump at tile 3 → 4","evidence":[{"run":"r1","tick":12,"event_ids":[]}],"by":"agent","created":"2026-12-30T00:00:02Z","build":null,"writer":{"mode":"assisted","strict":false,"facts":["experience"]},"source":"reflect-writer","model":"m1"}"#,
                    "\n",
                ),
            ),
            (
                "escapes_and_legacy.jsonl",
                concat!(
                    r#"{"id":"e1","fact":"line1\nline2\t\"quoted\"","evidence":[{"run":"r2","tick":20,"event_ids":["e4","e5"]}],"by":"agent","created":"2026-12-30T00:01:00Z","build":"def456","writer":{"mode":"blind","strict":true,"facts":[]},"claim":{"key":"jump_rise","tenths":30}}"#,
                    "\n",
                    r#"{"id":"e2","fact":"unicode: café ♠","evidence":[],"by":"planner","created":"2026-12-30T00:02:00Z","build":"def456","writer":{"mode":"blind","strict":true,"facts":[]},"replaces":"e1","retracted":true}"#,
                    "\n",
                ),
            ),
        ];
        let (_d, mut c) = open_tmp();
        write_tx(&mut c, |tx| {
            for (name, text) in samples {
                let lines = crate::notebook::clean_lines(text)?;
                assert_eq!(add(tx, name, &lines)?, lines.len(), "{name}");
                assert_eq!(bytes(&entries(tx, name, 0)?), text, "{name}");
            }
            Ok(())
        })
        .unwrap();
    }
}
