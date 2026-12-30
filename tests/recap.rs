//! Spec 0 step 7b (docs/run-settings-and-memory-0.md 4.3, 4.5): `recap` leaks nothing the run's view hides and
//! its regenerated observations match what `act` showed.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");

/// A game whose header has a told hint, whose opening scene's place carries a told string, whose perception
/// has a told line, and whose directory (so every recorded argv) carries an arm name.
fn setup(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(name)
        .join("armsecret-game");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mock = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py");
    fs::write(dir.join("playtrace.toml"), format!("adapter = [\"python3\", {:?}, \"--flights\", \"--told\", \"--told-place\"]\nhash_interval = 30\n", mock.to_str().unwrap())).unwrap();
    dir
}

fn pt(args: &[&str], env: &[(&str, &str)]) -> Output {
    Command::new(BIN)
        .args(args)
        .envs(env.iter().copied())
        .output()
        .unwrap()
}

fn ok(args: &[&str]) -> String {
    let o = pt(args, &[]);
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn run_of(out: &str) -> String {
    out.lines()
        .find_map(|l| l.strip_prefix("run "))
        .unwrap()
        .to_string()
}

/// A fork at tick 10 of a story run; after it two deaths (ticks 20 and 25: `x >= 40` on the ground), a jump, a wait.
fn session(g: &Path, extra: &[&str]) -> String {
    let mut a = vec!["new", g.to_str().unwrap(), "--start", "story"];
    a.extend(extra);
    let parent = run_of(&ok(&a));
    ok(&["act", &parent, "hold right 10"]);
    let f = run_of(&ok(&[
        "fork",
        &parent,
        "--at",
        "10",
        "--experience-window",
        "fork",
    ]));
    // two acts: the two deaths inside `hold right 15` end a step, so a `; hold jump 1` after it would not run
    ok(&["act", &f, "hold right 15"]);
    ok(&["act", &f, "hold jump 1"]);
    ok(&["act", &f, "hold right jump 10"]);
    ok(&["act", &f, "hold right 25"]);
    ok(&["act", &f, "wait 60"]);
    f
}

const SECRETS: [&str; 7] = [
    "armsecret",
    "jumps 15 units",
    "the wall is at 40",
    "Ledge reach",
    "ran into the wall",
    "back to the checkpoint",
    "told:",
];

fn assert_clean(out: &str) {
    for s in SECRETS {
        assert!(!out.contains(s), "{s:?} leaked:\n{out}");
    }
}

#[test]
fn a_blind_recap_prints_none_of_the_hints_told_lines_fail_data_or_argv() {
    let g = setup("recap-blind");
    let f = session(&g, &["--preset", "play"]);
    let deaths = ok(&["recap", &f]);
    assert!(deaths.contains("deaths after the fork: 2"), "{deaths}");
    assert!(
        deaths.contains("death 1 tick 20 place - x - last acts: hold"),
        "{deaths}"
    );
    assert!(deaths.contains("last place: THE GATE"), "{deaths}");
    let turns = ok(&["recap", &f, "--last-turns", "3"]);
    assert!(
        turns.contains("last 3 acts after the fork") && turns.contains("act 3 tick 121 wait"),
        "{turns}"
    );
    assert!(turns.contains("You stand at x=100"), "{turns}");
    let json = ok(&["recap", &f, "--last-turns", "3", "--json"]);
    let j: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(j["acts"].as_array().unwrap().len(), 3);
    assert_eq!(j["acts"][2]["verb"], "wait");
    assert!(j["deaths"].is_null());
    // the opening scene's place is told: the blind view hides it, and with it the first death's place
    let jd: Value = serde_json::from_str(&ok(&["recap", &f, "--json"])).unwrap();
    assert!(jd["deaths"][0]["place"].is_null() && jd["deaths"][0]["tick"] == 20);
    for out in [&deaths, &turns, &json] {
        assert_clean(out);
    }
    // under a role the same, and the run directory is no argument to print
    let o = pt(
        &["recap", &f, "--last-turns", "3"],
        &[("PLAYTRACE_ROLE", "reflect")],
    );
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success());
    assert_clean(&out);
    assert!(!out.contains("runs/"), "{out}");
}

#[test]
fn a_told_view_shows_the_told_place_and_nothing_else_the_view_hides() {
    let g = setup("recap-told");
    let f = session(&g, &["--preset", "told"]);
    let out = ok(&["recap", &f]);
    assert!(
        out.contains("place MARKET STREET told: the wall is at 40"),
        "{out}"
    );
    let turns = ok(&["recap", &f, "--last-turns", "2"]);
    assert!(
        turns.contains("Ledge reach: about 1.5 tiles."),
        "the told view shows the told line:\n{turns}"
    );
    for s in [
        "armsecret",
        "jumps 15 units",
        "ran into the wall",
        "back to the checkpoint",
    ] {
        assert!(
            !out.contains(s) && !turns.contains(s),
            "{s:?} leaked:\n{out}\n{turns}"
        );
    }
}

#[test]
fn the_regenerated_observation_is_the_one_act_showed_and_the_note_and_the_config_default_are_read()
{
    let g = setup("recap-bytes");
    let cfg = g.join("run.toml");
    fs::write(&cfg, "[limits]\nrecap_last_turns = 2\n").unwrap();
    let gs = g.to_str().unwrap();
    let r = run_of(&ok(&[
        "new",
        gs,
        "--start",
        "story",
        "--preset",
        "learn-free",
        "--config",
        cfg.to_str().unwrap(),
    ]));
    ok(&["act", &r, "hold right 15"]);
    std::thread::sleep(std::time::Duration::from_millis(1100)); // a note's `created` has second resolution
    ok(&["save-note", "--run", &r, "the wall at 40 needs a jump"]);
    ok(&["act", &r, "hold right jump 4"]);
    ok(&["act", &r, "wait 30"]);
    let j: Value = serde_json::from_str(&ok(&["recap", &r, "--last-turns", "--json"])).unwrap();
    let acts = j["acts"].as_array().unwrap();
    assert_eq!(
        acts.len(),
        2,
        "bare --last-turns takes limits.recap_last_turns"
    );
    let last = acts[1]["observation"].as_str().unwrap();
    assert!(
        last.contains("NOTES (yours, may be wrong)") && last.contains("EXPERIENCE jumps"),
        "{last}"
    );
    let live = ok(&["act", &r, "look"]);
    assert_eq!(
        live.strip_suffix("\n\n").unwrap(),
        last,
        "recap's observation is byte for byte what a live look shows at that tick"
    );
    // an explicit N wins over the config; an observation before the note was written has no NOTES block
    let all: Value =
        serde_json::from_str(&ok(&["recap", &r, "--last-turns", "3", "--json"])).unwrap();
    assert_eq!(all["acts"].as_array().unwrap().len(), 3);
    assert!(
        !all["acts"][0]["observation"]
            .as_str()
            .unwrap()
            .contains("NOTES"),
        "{all}"
    );
}

#[test]
fn the_current_reflect_writer_note_is_shown() {
    let g = setup("recap-note");
    let r = run_of(&ok(&[
        "new",
        g.to_str().unwrap(),
        "--start",
        "story",
        "--preset",
        "learn",
        "--memory-write",
        "reflect-writer",
    ]));
    ok(&["act", &r, "hold right 15"]);
    ok(&["act", &r, "quit"]);
    ok(&["save-note", "--run", &r, "jump before x=40"]);
    let out = ok(&["recap", &r, "--last-turns", "1"]);
    assert!(out.contains("current note: jump before x=40"), "{out}");
}
