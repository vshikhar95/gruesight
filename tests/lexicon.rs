//! The lexicon is applied at every formatting point, the
//! player reads no path under a role or a lexicon, notes are tied to their lexicon, and `leak-check` counts what
//! got through. Against the mock adapter, whose story start has a "Guard" (events, say lines, perception, layout).

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");
const LEX: &str = "forbid = [\"mock\", \"armsecret\"]\n\
[[map]]\nfrom = \"guard\"\nto = \"sentry\"\nplural = \"guards:sentries\"\n\
[[map]]\nfrom = \"hero\"\nto = \"pilgrim\"\n\
[[map]]\nfrom = \"gate\"\nto = \"portal\"\n\
[[map]]\nfrom = \"market\"\nto = \"bazaar\"\n\
[[map]]\nfrom = \"halt\"\nto = \"stop\"\n";

fn setup(name: &str, adapter_flags: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(name)
        .join("armsecret-game");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("runs")).unwrap();
    let mock = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mock_adapter.py");
    fs::write(
        dir.join("playtrace.toml"),
        format!(
            "adapter = [\"python3\", {:?}{adapter_flags}]\nhash_interval = 30\n",
            mock.to_str().unwrap()
        ),
    )
    .unwrap();
    dir
}

fn lex(g: &Path, name: &str, text: &str) -> String {
    let p = g.join("runs").join(name);
    fs::write(&p, text).unwrap();
    p.to_str().unwrap().to_string()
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

fn err(args: &[&str]) -> String {
    let o = pt(args, &[]);
    assert!(
        !o.status.success(),
        "{args:?} should fail: {}",
        String::from_utf8_lossy(&o.stdout)
    );
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn run_of(out: &str) -> String {
    out.lines()
        .find_map(|l| l.strip_prefix("run "))
        .unwrap()
        .to_string()
}

fn new_run(g: &Path, extra: &[&str]) -> String {
    let mut a = vec!["new", g.to_str().unwrap(), "--start", "story"];
    a.extend(extra);
    run_of(&ok(&a))
}

fn header(run: &str) -> Value {
    serde_json::from_str(
        fs::read_to_string(Path::new(run).join("trace.jsonl"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap()
}

/// Words the player must never read once `LEX` is on.
const FROM: [&str; 5] = ["guard", "hero", "gate", "market", "halt"];

fn assert_disguised(what: &str, text: &str) {
    let low = text.to_lowercase();
    for w in FROM {
        // a letter run equal to the word (`guard_hurt` and `guard#2` count, `guarded` does not)
        assert!(
            !low.split(|c: char| !c.is_alphabetic())
                .any(|t| t == w || t == format!("{w}s")),
            "{what}: {w:?} in {text}"
        );
    }
    assert!(
        !low.contains("armsecret") && !low.contains("mock"),
        "{what}: {text}"
    );
}

#[test]
fn everything_the_player_reads_is_mapped_and_leak_check_is_clean() {
    let g = setup("lex_all", ", \"--told\"");
    let gd = g.to_str().unwrap();
    let l = lex(&g, "x.toml", LEX);
    let out = ok(&["new", gd, "--start", "story", "--lexicon", &l]);
    let run = run_of(&out);
    assert_disguised("new", &out.replace(&run, "RUN"));
    assert!(
        out.contains("lexicon=") && !out.contains("lexicon=none"),
        "{out}"
    );
    assert!(
        out.contains("hint: the pilgrim moves 2 px per frame"),
        "{out}"
    );
    let h = header(&run);
    assert_eq!(h["lexicon"]["file"], "private/lexicon.toml");
    assert_eq!(h["lexicon"]["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(
        fs::read(Path::new(&run).join("private/lexicon.toml")).unwrap(),
        fs::read(&l).unwrap()
    );
    // steps: events (the kind stays, string values are mapped), say lines, the perception, help
    let step = ok(&[
        "act",
        &run,
        "hold right 12; hold right 30; hold right jump 5",
    ]);
    assert_disguised("step", &step);
    assert!(
        step.contains("> hold right 30") && step.contains("sentry"),
        "{step}"
    );
    assert!(
        step.contains("\"speaker\":\"Sentry\"") && step.contains("Stop! Who goes there?"),
        "{step}"
    );
    assert_disguised("help", &ok(&["act", &run, "help"]));
    // json forms: string values are mapped, keys never are
    let look = ok(&["act", &run, "look json"]);
    assert_disguised("look json", &look);
    let v: Value = serde_json::from_str(look.trim()).unwrap();
    assert!(
        v["entities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["id"] == "sentry" && e["name"] == "Sentry"),
        "{look}"
    );
    assert!(v.get("entities").is_some() && v.get("tick").is_some());
    assert_disguised("layout", &ok(&["act", &run, "layout"]));
    // errors: the typed word is mapped too, and no path appears
    let e = err(&["act", &run, "hold guard 3"]);
    assert_disguised("usage error", &e);
    assert!(e.contains("unknown button \"sentry\""), "{e}");
    let e = err(&["act", &run, "hold right 3; hold guard 3"]);
    assert_disguised("batch error", &e);
    assert!(e.contains("command 2 of 2"), "{e}");
    // recap: both forms
    for a in [
        vec!["recap", &run, "--last-turns", "3"],
        vec!["recap", &run],
        vec!["recap", &run, "--json", "--last-turns", "2"],
    ] {
        assert_disguised("recap", &ok(&a));
    }
    // view.log holds what was shown, mapped; leak-check finds nothing
    let log = fs::read_to_string(Path::new(&run).join("private/view.log")).unwrap();
    assert!(log.contains("sentry") && log.contains("pilgrim"), "{log}");
    assert_disguised("view.log", &log);
    let lc = ok(&["leak-check", &run, "--game", gd]);
    assert!(lc.contains("clean"), "{lc}");
    let j: Value =
        serde_json::from_str(&ok(&["leak-check", &run, "--json", "--game", gd])).unwrap();
    assert_eq!(
        (j["hits"].as_u64(), j["clean"].as_bool()),
        (Some(0), Some(true))
    );
    assert!(j["view_log_bytes"].as_u64().unwrap() > 100);
}

#[test]
fn a_leak_is_counted_and_exits_1_and_extra_files_are_scanned() {
    let g = setup("lex_dirty", "");
    let gd = g.to_str().unwrap();
    // the kind `npc_in` is not a lexicon word and stays in event lines: mapping its token leaks it by design
    let l = lex(
        &g,
        "dirty.toml",
        "[[map]]\nfrom = \"npc\"\nto = \"visitor\"\n",
    );
    let run = new_run(&g, &["--lexicon", &l]);
    ok(&["act", &run, "hold right 40"]);
    let o = pt(&["leak-check", &run, "--game", gd], &[]);
    assert_eq!(o.status.code(), Some(1));
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(text.contains("view.log: from \"npc\" x"), "{text}");
    let j: Value =
        serde_json::from_slice(&pt(&["leak-check", &run, "--json", "--game", gd], &[]).stdout)
            .unwrap();
    assert_eq!(j["clean"], false);
    // a clean run, plus an --also file holding a forbidden word and the game id
    let l2 = lex(&g, "ok.toml", LEX);
    let run2 = new_run(&g, &["--lexicon", &l2]);
    ok(&["act", &run2, "hold right 5"]);
    assert!(ok(&["leak-check", &run2, "--game", gd]).contains("clean"));
    let stub = g.join("argv.log");
    fs::write(
        &stub,
        "playtrace act run wait 5\nthe MOCK game in armsecret-game\n",
    )
    .unwrap();
    let o = pt(
        &[
            "leak-check",
            &run2,
            "--also",
            stub.to_str().unwrap(),
            "--game",
            gd,
        ],
        &[],
    );
    assert_eq!(o.status.code(), Some(1));
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(
        text.contains("argv.log: forbid \"mock\" x1")
            && text.contains("argv.log: forbid \"armsecret\" x1")
            && text.contains("argv.log: game_dir \"armsecret-game\" x1"),
        "{text}"
    );
    // a run without a lexicon has nothing to check
    assert!(err(&["leak-check", &new_run(&g, &[])]).contains("no lexicon"));
}

#[test]
fn validation_confinement_fork_config_and_legacy_runs() {
    let g = setup("lex_misc", "");
    let gd = g.to_str().unwrap();
    // validation at load, and against the adapter's buttons and kinds once it is up
    for (text, want) in [
        ("[[map]]\nfrom = \"hold\"\nto = \"x\"\n", "command word"),
        (
            "[[map]]\nfrom = \"a\"\nto = \"x\"\n[[map]]\nfrom = \"b\"\nto = \"x\"\n",
            "duplicate to",
        ),
        ("[[map]]\nfrom = \"\"\nto = \"x\"\n", "empty"),
        (
            "[[map]]\nfrom = \"jump\"\nto = \"x\"\n",
            "button or an event kind",
        ),
        (
            "[[map]]\nfrom = \"a\"\nto = \"area\"\n",
            "button or an event kind",
        ),
    ] {
        let l = lex(&g, "bad.toml", text);
        let e = err(&["new", gd, "--start", "story", "--lexicon", &l]);
        assert!(e.contains(want), "{text}: {e}");
        assert!(
            fs::read_dir(g.join("runs"))
                .unwrap()
                .filter_map(Result::ok)
                .all(|d| d.path().is_file()),
            "no half-made run: {text}"
        );
    }
    // confined like the notebook
    let outside = g.join("outside.toml");
    fs::write(&outside, LEX).unwrap();
    assert!(err(&["new", gd, "--lexicon", outside.to_str().unwrap()]).contains("resolves outside"));
    // the run config's [lexicon] file, relative to the config
    let cfgdir = g.join("runs/cfg");
    fs::create_dir_all(&cfgdir).unwrap();
    fs::write(cfgdir.join("lx.toml"), LEX).unwrap();
    fs::write(cfgdir.join("run.toml"), "[lexicon]\nfile = \"lx.toml\"\n").unwrap();
    let run = new_run(&g, &["--config", cfgdir.join("run.toml").to_str().unwrap()]);
    assert_eq!(header(&run)["lexicon"]["file"], "private/lexicon.toml");
    // a fork inherits the lexicon (and its file), and its output is mapped
    ok(&["act", &run, "hold right 40"]); // the wall at tick 20 ends this step at tick 30 (a death ends a step)
    let f = run_of(&ok(&["fork", &run, "--at", "25"]));
    assert_eq!(header(&f)["lexicon"], header(&run)["lexicon"]);
    assert!(Path::new(&f).join("private/lexicon.toml").is_file());
    assert_disguised("fork", &ok(&["act", &f, "hold right 20"]));
    // legacy runs: nothing recorded, nothing written, output unchanged
    let old = new_run(&g, &[]);
    assert!(header(&old).get("lexicon").is_none());
    assert!(
        !Path::new(&old).join("private/lexicon.toml").exists()
            && !Path::new(&old).join("private").exists()
    );
    let out = ok(&["act", &old, "hold right 40"]);
    assert!(
        out.contains("\"speaker\":\"Guard\"") && out.contains("guard"),
        "{out}"
    );
    assert!(!ok(&["new", gd, "--start", "story"]).contains("settings:"));
}

#[test]
fn a_notebook_is_tied_to_the_lexicon_its_notes_were_written_under() {
    let g = setup("lex_notes", "");
    let gd = g.to_str().unwrap();
    let (a, b) = (
        lex(&g, "a.toml", LEX),
        lex(&g, "b.toml", &LEX.replace("sentry", "warden")),
    );
    let nb = g.join("runs/nb.jsonl");
    let nb = nb.to_str().unwrap();
    // a legacy note in the notebook: a lexicon run may not use it
    let old = new_run(&g, &[]);
    ok(&["save-note", "--run", &old, "--notebook", nb, "an old fact"]);
    let e = err(&[
        "new",
        gd,
        "--start",
        "story",
        "--lexicon",
        &a,
        "--memory",
        "on",
        "--notebook",
        nb,
    ]);
    assert!(e.contains("another lexicon or none"), "{e}");
    // a run that does not use the notebook is fine
    new_run(&g, &["--lexicon", &a, "--memory", "off"]);
    // a note written under lexicon a: readable under a, refused under b, and a legacy reader does not see it
    let nb2 = g.join("runs/nb2.jsonl");
    let nb2 = nb2.to_str().unwrap();
    let w = new_run(
        &g,
        &[
            "--lexicon",
            &a,
            "--memory",
            "on",
            "--memory-write",
            "free",
            "--notebook",
            nb2,
        ],
    );
    ok(&["act", &w, "hold right 5"]);
    let noted = ok(&["save-note", "--run", &w, "the sentry is slow"]);
    assert!(noted.contains("noted"), "{noted}");
    let line = fs::read_to_string(nb2).unwrap();
    assert!(line.contains("\"lexicon\":\""), "{line}");
    let r = new_run(&g, &["--lexicon", &a, "--memory", "on", "--notebook", nb2]);
    assert!(
        ok(&["act", &r, "look"]).contains("NOTES")
            && ok(&["act", &r, "look"]).contains("the sentry is slow")
    );
    let e = err(&[
        "new",
        gd,
        "--start",
        "story",
        "--lexicon",
        &b,
        "--memory",
        "on",
        "--notebook",
        nb2,
    ]);
    assert!(e.contains("another lexicon or none"), "{e}");
    let e = err(&["fork", &r, "--at", "0", "--lexicon", &b]);
    assert!(e.contains("another lexicon or none"), "{e}");
    // legacy notes stay visible to readers without a lexicon, and a lexicon note does not
    let lr = new_run(&g, &["--memory", "on", "--notebook", nb]);
    assert!(ok(&["act", &lr, "look"]).contains("an old fact"));
    let nr = new_run(&g, &["--memory", "on", "--notebook", nb2]);
    assert!(!ok(&["act", &nr, "look"]).contains("NOTES"));
}

#[test]
fn under_a_role_no_path_reaches_the_player_and_adapter_stderr_goes_to_a_file() {
    let g = setup("lex_role", ", \"--noisy\"");
    let gd = g.to_str().unwrap();
    let run = new_run(&g, &[]);
    let role = [("PLAYTRACE_ROLE", "player")];
    let tmp = env!("CARGO_TARGET_TMPDIR");
    let assert_pathfree = |what: &str, o: &Output| {
        let all = format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        assert!(
            !all.contains(tmp) && !all.contains("armsecret") && !all.contains("NOISE"),
            "{what}: {all}"
        );
    };
    // a replay act: the unpinned-run note is printed (path-free), the adapter's noise is not
    let o = pt(&["act", &run, "hold right 3"], &role);
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("note: run is not pinned to a commit"));
    assert_pathfree("act", &o);
    assert!(
        fs::read_to_string(Path::new(&run).join("private/adapter.stderr"))
            .unwrap()
            .contains("NOISE")
    );
    // errors that carry paths: a missing run, a wrong game dir
    let o = pt(&["act", &format!("{gd}/runs/nonexistent"), "look"], &role);
    assert!(!o.status.success());
    assert_pathfree("missing run", &o);
    assert!(String::from_utf8_lossy(&o.stderr).contains("error[failed]:")); // a role reads the three-line form
    let o = pt(
        &[
            "act",
            &run,
            "--game",
            &format!("{tmp}/lex_role/nowhere"),
            "look",
        ],
        &role,
    );
    assert_pathfree("bad game", &o);
    // an explicit PLAYTRACE_ADAPTER_STDERR is respected
    let mine = g.join("mine.log");
    pt(
        &["act", &run, "wait 1"],
        &[
            ("PLAYTRACE_ROLE", "player"),
            ("PLAYTRACE_ADAPTER_STDERR", mine.to_str().unwrap()),
        ],
    );
    assert!(fs::read_to_string(&mine).unwrap().contains("NOISE"));
    // without a role (and no lexicon) the output is what it was: the noise still reaches stderr
    let o = pt(&["act", &run, "hold right 3"], &[]);
    assert!(String::from_utf8_lossy(&o.stderr).contains("NOISE"));
    // a lexicon alone also redacts paths: the player's `session` prints no run directory
    let l = lex(&g, "x.toml", LEX);
    let mut c = Command::new(BIN)
        .args(["session", gd, "--start", "story", "--lexicon", &l])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    c.stdin
        .take()
        .unwrap()
        .write_all(b"hold right 3\nhold guard 3\n")
        .unwrap();
    let o = c.wait_with_output().unwrap();
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        !all.contains(tmp) && !all.contains("armsecret"),
        "session: {all}"
    );
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(
        text.contains("run <run>") && text.contains("error: unknown button \"sentry\""),
        "{text}"
    );
}

/// A recursive listing of a directory: every file's relative path, size and bytes' sha (std only: length plus a byte sum is enough to see an append).
fn tree(dir: &Path) -> Vec<(String, u64, u64)> {
    fn walk(base: &Path, d: &Path, out: &mut Vec<(String, u64, u64)>) {
        let mut ents: Vec<_> = fs::read_dir(d)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .collect();
        ents.sort();
        for p in ents {
            let rel = p.strip_prefix(base).unwrap().display().to_string();
            if p.is_dir() {
                out.push((format!("{rel}/"), 0, 0));
                walk(base, &p, out);
            } else {
                let b = fs::read(&p).unwrap();
                out.push((
                    rel,
                    b.len() as u64,
                    b.iter()
                        .fold(0u64, |a, x| a.wrapping_mul(31).wrapping_add(u64::from(*x))),
                ));
            }
        }
    }
    let mut out = vec![];
    walk(dir, dir, &mut out);
    out
}

#[test]
fn a_command_that_refuses_a_directory_writes_nothing_into_it() {
    // item 8: the refusal is decided before any tee or sidecar write. A legacy run under a lexicon is where view.log used to grow.
    let g = setup("lex_refuse", "");
    let gd = g.to_str().unwrap();
    let l = lex(&g, "x.toml", LEX);
    let run = new_run(&g, &["--lexicon", &l]);
    ok(&["act", &run, "hold right 5"]);
    fs::remove_file(Path::new(&run).join("run.id")).unwrap(); // a legacy directory
    let before = tree(Path::new(&run));
    for args in [
        vec!["act", &run, "look"],
        vec!["act", &run, "hold right 3"],
        vec!["daemon", "start", &run, "--game", gd],
        vec!["fork", &run, "--at", "1", "--game", gd],
        vec!["close", &run, "--reason", "closed_by_harness", "--game", gd],
    ] {
        let e = err(&args);
        assert!(e.contains("playtrace import"), "{args:?}: {e}");
        assert_eq!(
            tree(Path::new(&run)),
            before,
            "{args:?} wrote into the legacy directory"
        );
    }
    // a run of another workspace and a closed run: the refusal writes nothing either
    let other = tempfile::tempdir().unwrap();
    let r2 = new_run(&g, &["--lexicon", &l]);
    let b2 = tree(Path::new(&r2));
    let o = pt(
        &["act", &r2, "look"],
        &[("PLAYTRACE_WORKSPACE", other.path().to_str().unwrap())],
    );
    assert!(!o.status.success());
    assert_eq!(
        tree(Path::new(&r2)),
        b2,
        "a foreign workspace's refusal wrote into the run"
    );
    // item 10: a run directory outside its game's folder needs `--game`, and the refusal names the directory, not a `<run>` placeholder
    let away = tempfile::tempdir().unwrap();
    let moved = away.path().join("moved-run");
    fs::create_dir_all(&moved).unwrap();
    for f in ["run.id", "trace.jsonl", "inputs.jsonl", "hashes.jsonl"] {
        fs::copy(Path::new(&r2).join(f), moved.join(f)).unwrap();
    }
    fs::create_dir_all(moved.join("private")).unwrap();
    fs::copy(
        Path::new(&r2).join("private/lexicon.toml"),
        moved.join("private/lexicon.toml"),
    )
    .unwrap();
    let e = err(&["act", moved.to_str().unwrap(), "look"]);
    assert!(
        e.contains("pass --game") && e.contains("moved-run") && !e.contains("<run>"),
        "{e}"
    );
    ok(&["close", &r2, "--reason", "closed_by_harness", "--game", gd]);
    let b3 = tree(Path::new(&r2));
    let e = err(&["act", &r2, "hold right 3"]);
    assert!(e.contains("closed"), "{e}");
    assert_eq!(
        tree(Path::new(&r2)),
        b3,
        "a step on a closed run wrote into it"
    );
}
