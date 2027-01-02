//! Test support: a real run directory made by `Run` on the mock game, and the same run as store rows.
//!
//! The store's file formats must equal what the run path writes today, so the tests that prove it start
//! from files written by the real writers (`Run::create`, `step_until`, `fork::fork`) instead of from bytes
//! typed by hand. `import` reads such a directory back into rows the way the run path will commit them
//! (`tests/store_wiring.rs` tests the same on live runs).

use super::commit::{StepOutcome, StepWall, close_run, commit_step};
use super::runs::{NewRun, create_run};
use crate::config::Game;
use crate::protocol::{CoreKind, Mode};
use crate::run::{Extra, Invocation, Run};
use rusqlite::Connection;
use serde_json::json;
use std::path::{Path, PathBuf};

/// A game dir under `root` whose adapter is the mock (`tests/mock_adapter.py`), hash interval 30.
pub fn game(root: &Path) -> Game {
    std::fs::create_dir_all(root).unwrap();
    let mock = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py");
    let toml = format!(
        "adapter = [\"python3\", {:?}]\nhash_interval = 30\n\n[settings]\nspeed = 2\n",
        mock.to_str().unwrap()
    );
    std::fs::write(root.join("gruesight.toml"), toml).unwrap();
    Game::load(root).unwrap()
}

/// What `gruesight new` does: a fresh run, its adapter stopped, its directory returned.
pub fn fresh(game: &Game) -> PathBuf {
    // The "story0" start opens with scene, music and objective events, so the opening rows are not empty.
    let run = Run::create(
        game,
        7,
        Some("story0".into()),
        Mode::Assisted,
        false,
        false,
        Extra::default(),
    )
    .unwrap();
    let dir = run.dir.clone();
    run.finish(false).unwrap();
    dir
}

/// A run of four steps, 86 ticks, committed through the real run path: a tip, two autoplay core rows (they ride
/// with the next step), an `until`, two wall-clock invocations.
pub fn played(game: &Game) -> PathBuf {
    let mut run = Run::create(
        game,
        7,
        None,
        Mode::Assisted,
        false,
        false,
        Extra::default(),
    )
    .unwrap();
    let b = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    run.invocation = Invocation {
        command: Some("gruesight act one".into()),
        agent_session: Some("session-1".into()),
        tool_use_id: Some("toolu_1".into()),
    };
    run.step(&b(&["right"]), 20, None).unwrap();
    run.commit_call("hold right 20", "one").unwrap();
    run.record_core(
        CoreKind::Decision,
        json!({"action": "step 45", "policy": "p"}),
    )
    .unwrap();
    run.invocation = Invocation {
        command: Some("gruesight act two".into()),
        agent_session: None,
        tool_use_id: None,
    };
    run.step(&[], 45, Some("a tip")).unwrap();
    run.commit_call("wait 45", "two").unwrap();
    run.record_core(CoreKind::Goal, json!({"text": "reach the flag"}))
        .unwrap();
    run.step_until(&b(&["left"]), 12, Some(("never", &|_| false)), None)
        .unwrap();
    run.commit_call("hold left 12", "three").unwrap();
    run.step(&b(&["right", "jump"]), 9, None).unwrap();
    run.commit_call("hold right jump 9", "four").unwrap();
    let dir = run.dir.clone();
    run.finish(false).unwrap();
    dir
}

/// Read a run directory (`import::read_legacy`) into a new run row (opening events and hash included) and commit
/// its inputs as steps: `groups[i]` is how many consecutive inputs step `i + 1` holds (empty: no steps). A
/// `run_end` closes the run. A step takes its first input's wall start and invocation and its last input's wall
/// end. Returns the run id.
pub fn import(c: &mut Connection, dir: &Path, groups: &[usize]) -> String {
    let l = super::import::read_legacy(dir).unwrap();
    assert_eq!(
        groups.iter().sum::<usize>(),
        l.steps.len(),
        "groups must cover every input"
    );
    let run = create_run(
        c,
        &NewRun {
            game_id: "mock".into(),
            game_name: "Mock".into(),
            build_id: "mock-build".into(),
            header_json: serde_json::to_string(&l.header).unwrap(),
            opening_events: l.opening.clone(),
            opening_hash: Some(l.hash0.clone()),
            ..NewRun::default()
        },
    )
    .unwrap();
    let (mut at, mut first) = (0u64, 0usize);
    for (n, &size) in groups.iter().enumerate() {
        let part = &l.steps[first..first + size];
        let mut o = StepOutcome {
            inputs: vec![],
            events: vec![],
            hashes: vec![],
            tick_after: at,
            text: format!("observation {}", n + 1),
            dropped_inputs: 0,
            skills: vec![],
        };
        for s in part {
            o.inputs.push(s.input.clone());
            o.events.extend(s.events.clone());
            o.hashes.extend(s.hashes.clone());
            o.tick_after += s.input.ticks;
        }
        let wall = StepWall {
            start: part[0].wall.start.clone(),
            end: part[size - 1].wall.end.clone(),
            invocation: part[0].wall.invocation.clone(),
            session: None,
        };
        at = o.tick_after;
        first += size;
        commit_step(c, &run, n as u64, &format!("step {}", n + 1), wall, o).unwrap();
    }
    if let Some(reason) = l.end {
        close_run(c, &run, super::import::end_reason(Some(reason))).unwrap();
    }
    run
}
