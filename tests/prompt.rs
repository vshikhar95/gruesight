//! `playtrace prompt`: relay-0 stays byte for byte what the old Bash relay built; player-1 slots.

use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_playtrace");

fn prompt(args: &[&str]) -> Vec<u8> {
    let o = Command::new(BIN).arg("prompt").args(args).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    o.stdout
}

/// relay-0 is the old Bash relay's prompt, kept byte for byte (an earlier experiment's relay prompt is part of its record). The relay itself no longer builds it (it asks
/// `playtrace prompt --run` for the step/look/help wording); these are the old relay.sh's printf results for 40 acts, from before it was rewired.
#[test]
fn relay0_stays_byte_exact() {
    let want: [(bool, bool, bool, &str); 5] = [
        (
            false,
            false,
            false,
            "The playtrace CLI is `playtrace`, already set to this session's run: write `playtrace act <command>`, with no run directory.\nStart with: playtrace act look\nPlay about 40 act commands; the session ends after the last one.",
        ),
        (
            true,
            false,
            false,
            "The playtrace CLI is `playtrace`, already set to this session's run: write `playtrace act <command>`, with no run directory.\nThe run is already in progress; it continues from wherever the previous session stopped.\nStart with: playtrace act look\nPlay about 40 act commands; the session ends after the last one.",
        ),
        (
            true,
            true,
            false,
            "The playtrace CLI is `playtrace`, already set to this session's run: write `playtrace act <command>`, with no run directory.\nThe run is already in progress; it continues from wherever the previous session stopped.\nStart with: playtrace act look\nA notebook for this game persists across runs; read it or add to it if you want.\nPlay about 40 act commands; the session ends after the last one.",
        ),
        (
            false,
            true,
            false,
            "The playtrace CLI is `playtrace`, already set to this session's run: write `playtrace act <command>`, with no run directory.\nStart with: playtrace act look\nA notebook for this game persists across runs; read it or add to it if you want.\nPlay about 40 act commands; the session ends after the last one.",
        ),
        (
            true,
            true,
            true,
            "The playtrace CLI is `playtrace`, already set to this session's run: write `playtrace act <command>`, with no run directory.\nThe run is already in progress; it continues from wherever the previous session stopped.\nStart with: playtrace act look\nA notebook for this game persists across runs; read it or add to it if you want.\nPlay about 40 act commands.",
        ),
    ];
    for (cont, nbf, refl, text) in want {
        let mut a = vec![
            "--transport",
            "bash",
            "--template",
            "relay-0",
            "--acts",
            "40",
            "--part",
            "user",
        ];
        if cont {
            a.push("--continuing");
        }
        if nbf {
            a.push("--notebook-write");
        }
        if refl {
            a.push("--reflect");
        }
        assert_eq!(
            String::from_utf8(prompt(&a)).unwrap(),
            text,
            "continuing={cont} notebook={nbf} reflect={refl}"
        );
    }
    // relay-0's system part is empty: the agent file supplies it
    assert!(
        prompt(&[
            "--transport",
            "bash",
            "--template",
            "relay-0",
            "--acts",
            "1",
            "--part",
            "system"
        ])
        .is_empty()
    );
}

fn sys(extra: &[&str], transport: &str) -> String {
    let mut a = vec!["--transport", transport, "--acts", "30", "--part", "system"];
    a.extend_from_slice(extra);
    String::from_utf8(prompt(&a)).unwrap()
}

#[test]
fn player1_slots() {
    let bash = sys(&[], "bash");
    assert!(bash.contains("shows what you see now. Write every command as `playtrace act <command>`, one per call, with nothing before `playtrace`; the session's run is filled in for you.\nStart with `act look`"), "{bash}");
    assert!(
        bash.ends_with(
            "choosing the next command.\nWhen done, reply with one sentence on how far you got."
        ),
        "{bash}"
    );
    let read = sys(&["--notebook-read"], "bash");
    assert!(read.contains("next command.\nA notebook for this game persists across runs; read it with notes.\nWhen done"), "{read}");
    let rw = sys(
        &["--notebook-read", "--notebook-write", "--continuing"],
        "bash",
    );
    assert!(rw.contains("next command.\nThe run is already in progress; it continues from wherever the previous session stopped.\nA notebook for this game persists across runs; read it with notes, or add to it with note.\nWhen done"), "{rw}");
    // the Bash template follows `budget_shown` like `player-2`: the count only when the run shows it
    assert_eq!(
        String::from_utf8(prompt(&[
            "--transport",
            "bash",
            "--acts",
            "30",
            "--part",
            "user"
        ]))
        .unwrap(),
        "Play as far as you can."
    );
    assert_eq!(
        String::from_utf8(prompt(&[
            "--transport",
            "bash",
            "--acts",
            "30",
            "--budget-shown",
            "start",
            "--part",
            "user"
        ]))
        .unwrap(),
        "Play about 30 act commands; the session ends after the last one."
    );
    let o = Command::new(BIN)
        .args([
            "prompt",
            "--transport",
            "bash",
            "--acts",
            "3",
            "--notebook-write",
        ])
        .output()
        .unwrap();
    assert!(!o.status.success());
    let j: serde_json::Value =
        serde_json::from_slice(&prompt(&["--transport", "bash", "--acts", "3", "--json"])).unwrap();
    assert_eq!(j["template_id"], "player-1");
    assert_eq!(j["system_sha256"].as_str().unwrap().len(), 64);
}

/// A template id names one text: `player-1` is the Bash wording and refuses the tool transports, `player-2` the tool wording.
#[test]
fn player2_is_the_tool_wording_and_each_id_has_one_text() {
    let mcp = sys(&[], "mcp");
    assert!(mcp.contains("shows what you see now. Use the step tool for every action.\nStart with the `look` tool, then call `help` once"), "{mcp}");
    assert!(
        !mcp.contains("act tool") && !mcp.contains("act look"),
        "{mcp}"
    );
    assert_eq!(sys(&[], "api"), mcp);
    assert!(!mcp.contains("notebook") && !mcp.contains("already in progress"));
    let rw = sys(
        &["--notebook-read", "--notebook-write", "--continuing"],
        "mcp",
    );
    assert!(rw.contains("next action.\nThe run is already in progress; it continues from wherever the previous session stopped.\nA notebook for this game persists across runs; read it with list_notes, or add to it with save_note.\nWhen done"), "{rw}");
    // the step count is named only when the run shows its budget: render the prompt for each of the three settings
    let user = |shown: &[&str]| {
        String::from_utf8(prompt(
            &[
                &["--transport", "mcp", "--acts", "30", "--part", "user"],
                shown,
            ]
            .concat(),
        ))
        .unwrap()
    };
    assert_eq!(user(&[]), "Play as far as you can.", "no setting is hidden");
    assert_eq!(
        user(&["--budget-shown", "hidden"]),
        "Play as far as you can."
    );
    for shown in ["start", "every_step"] {
        assert_eq!(
            user(&["--budget-shown", shown]),
            "Play about 30 steps; the session ends after the last one.",
            "{shown}"
        );
    }
    assert!(
        !Command::new(BIN)
            .args([
                "prompt",
                "--transport",
                "mcp",
                "--acts",
                "30",
                "--budget-shown",
                "always"
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
    let j: serde_json::Value =
        serde_json::from_slice(&prompt(&["--transport", "mcp", "--acts", "3", "--json"])).unwrap();
    assert_eq!(j["template_id"], "player-2");
    // an id is never rendered with the other transport's wording
    for (t, tr) in [
        ("player-1", "mcp"),
        ("player-1", "api"),
        ("player-2", "bash"),
    ] {
        let o = Command::new(BIN)
            .args(["prompt", "--template", t, "--transport", tr, "--acts", "3"])
            .output()
            .unwrap();
        assert!(!o.status.success(), "{t} with {tr}");
    }
    // the same id renders the same text however it is asked for: player-1 on bash with the template named or defaulted
    assert_eq!(
        prompt(&[
            "--transport",
            "bash",
            "--template",
            "player-1",
            "--acts",
            "9",
            "--json"
        ]),
        prompt(&["--transport", "bash", "--acts", "9", "--json"])
    );
}
