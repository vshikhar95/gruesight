//! `playtrace prompt`: the one renderer of player prompts. Templates are compiled in (src/prompts/), so they follow the pinned binary.

use anyhow::{Result, bail};
use serde_json::json;

const CONTINUING: &str =
    "The run is already in progress; it continues from wherever the previous session stopped.\n";
const RELAY_NOTEBOOK: &str =
    "A notebook for this game persists across runs; read it or add to it if you want.\n";
const CALL_BASH: &str = "Write every command as `playtrace act <command>`, one per call, with nothing before `playtrace`; the session's run is filled in for you.";

#[derive(clap::Args)]
pub struct PromptArgs {
    #[arg(long, default_value = "player", value_parser = ["player"])]
    pub role: String,
    #[arg(long, value_parser = ["bash", "mcp", "api"])]
    pub transport: String,
    /// The step budget, named in the user prompt only when the run shows it (`--budget-shown` / the run's setting).
    #[arg(long)]
    pub acts: u32,
    /// How the run shows its step budget: `hidden` (default: the prompt names no count), `start` or `every_step`.
    /// With `--run` the run's own setting is used instead.
    #[arg(long, value_parser = ["hidden", "start", "every_step"], conflicts_with = "run")]
    pub budget_shown: Option<String>,
    /// Take `budget_shown` from this run's row (one read of the run store).
    #[arg(long)]
    pub run: Option<std::path::PathBuf>,
    /// A relay chain's session k >= 2.
    #[arg(long)]
    pub continuing: bool,
    /// `relay-0` is today's relay prompt, byte for byte (its system prompt is empty: the agent file supplies it); `player-1`
    /// is the Bash wording (`playtrace act`); `player-2` is the step/look/help tool wording (MCP and the tool loop).
    /// Default: `player-1` for bash, `player-2` for mcp and api.
    #[arg(long, value_parser = ["relay-0", "player-1", "player-2"])]
    pub template: Option<String>,
    /// The memory-read setting: the notebook line is present (until `--preset P` exists, this flag stands for it).
    #[arg(long)]
    pub notebook_read: bool,
    /// The memory-write setting `free` (the note tools); needs --notebook-read in player-1.
    #[arg(long)]
    pub notebook_write: bool,
    /// relay-0 only: the reflect turn, whose end is not announced (spec 4.1).
    #[arg(long)]
    pub reflect: bool,
    /// Print {template_id, system, user, system_sha256, user_sha256}.
    #[arg(long)]
    pub json: bool,
    /// Print only this part, raw and without a trailing newline.
    #[arg(long, value_parser = ["system", "user"], conflicts_with = "json")]
    pub part: Option<String>,
    /// The run's goal line (`Knobs::goal_line`): taken from `--run`, or given by `playtrace play`.
    #[arg(skip)]
    pub goal: Option<String>,
}

pub struct Rendered {
    /// The template that was rendered.
    pub template: &'static str,
    pub system: String,
    pub user: String,
}

/// The templates, each id with the one text it names (system, user). `render` is the only reader of these files.
pub const TEMPLATES: &[(&str, &str, &str)] = &[
    ("relay-0", "", include_str!("prompts/relay-0.user.txt")),
    (
        "player-1",
        include_str!("prompts/player-1.system.txt"),
        include_str!("prompts/player-1.user.txt"),
    ),
    (
        "player-2",
        include_str!("prompts/player-2.system.txt"),
        include_str!("prompts/player-2.user.txt"),
    ),
];

fn template_of(a: &PromptArgs) -> &'static str {
    let id = a.template.as_deref().unwrap_or(if a.transport == "bash" {
        "player-1"
    } else {
        "player-2"
    });
    TEMPLATES
        .iter()
        .find(|t| t.0 == id)
        .map_or("player-1", |t| t.0)
}

/// The template's `(system, user)` text.
fn text_of(id: &str) -> (&'static str, &'static str) {
    TEMPLATES
        .iter()
        .find(|t| t.0 == id)
        .map(|t| (t.1, t.2))
        .expect("a template id from TEMPLATES")
}

/// The closing line of the `player-2` user prompt. Under `hidden` it names no count and no end (design D13: "You have N steps"
/// only if the plan says so).
// draft player text: the wording of both lines
const PLAY_HIDDEN: &str = "Play as far as you can.";
const PLAY_SHOWN: &str = "Play about {acts} steps; the session ends after the last one.";
/// The same, for the Bash template (`player-1`), whose unit is the act command.
const PLAY_SHOWN_BASH: &str =
    "Play about {acts} act commands; the session ends after the last one.";

pub fn render(a: &PromptArgs) -> Result<Rendered> {
    let (shown, goal) = match &a.run {
        Some(run) => {
            let k = crate::player_text::read_knobs(run, None)?;
            (
                k.budget_shown.clone(),
                k.goal_line()
                    .map(crate::player_text::PlayerText::into_string),
            )
        }
        None => (
            a.budget_shown.clone().unwrap_or_else(|| "hidden".into()),
            a.goal.clone(),
        ),
    };
    let shown_line = if template_of(a) == "player-1" {
        PLAY_SHOWN_BASH
    } else {
        PLAY_SHOWN
    };
    // a goal takes the place of "as far as you can"; what the budget line says of a limit stays with the settings' own sentences (`Knobs::instructions`)
    let play = if let Some(g) = goal {
        g
    } else if shown == "hidden" {
        PLAY_HIDDEN.to_string()
    } else {
        shown_line.replace("{acts}", &a.acts.to_string())
    };
    let fill = |t: &str, call: &str, nb: &str| {
        t.replace("{play}", &play)
            .replace("{call}", call)
            .replace("{continuing}", if a.continuing { CONTINUING } else { "" })
            .replace("{notebook}", nb)
            .replace("{acts}", &a.acts.to_string())
            .replace(
                "{end}",
                if a.reflect {
                    "."
                } else {
                    "; the session ends after the last one."
                },
            )
    };
    let id = template_of(a);
    let (system, user) = text_of(id);
    Ok(match id {
        "relay-0" => {
            if a.transport != "bash" {
                bail!("relay-0 is the Bash relay prompt; use --transport bash");
            }
            let nb = if a.notebook_read || a.notebook_write {
                RELAY_NOTEBOOK
            } else {
                ""
            };
            Rendered {
                template: id,
                system: String::new(),
                user: fill(user, CALL_BASH, nb),
            }
        }
        _ => {
            if (id == "player-1") != (a.transport == "bash") {
                bail!(
                    "{id} is for {}: the bash transport names `playtrace act`, the tool transports name the step tool",
                    if id == "player-1" {
                        "--transport bash (use player-2 for mcp or api)"
                    } else {
                        "--transport mcp or api (use player-1 for bash)"
                    }
                );
            }
            if a.notebook_write && !a.notebook_read {
                bail!("--notebook-write needs --notebook-read");
            }
            // the commands of the bash wording, the tools of the other
            let (list, save) = if id == "player-1" {
                ("notes", "note")
            } else {
                ("list_notes", "save_note")
            };
            let nb = match (a.notebook_read, a.notebook_write) {
                (false, _) => String::new(),
                (true, false) => {
                    format!("A notebook for this game persists across runs; read it with {list}.\n")
                }
                (true, true) => format!(
                    "A notebook for this game persists across runs; read it with {list}, or add to it with {save}.\n"
                ),
            };
            Rendered {
                template: id,
                system: fill(system, CALL_BASH, &nb),
                user: fill(user, CALL_BASH, &nb),
            }
        }
    })
}

pub fn run(a: PromptArgs) -> Result<()> {
    let r = render(&a)?;
    if let Some(p) = &a.part {
        print!("{}", if p == "system" { &r.system } else { &r.user });
    } else if a.json {
        let sha = |s: &str| crate::notebook::sha_hex(s.as_bytes());
        println!(
            "{}",
            json!({"template_id": r.template, "system": r.system, "user": r.user, "system_sha256": sha(&r.system), "user_sha256": sha(&r.user)})
        );
    } else {
        println!(
            "template {}\n--- system ---\n{}\n--- user ---\n{}",
            r.template, r.system, r.user
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(shown: Option<&str>) -> PromptArgs {
        PromptArgs {
            role: "player".into(),
            transport: "mcp".into(),
            acts: 25,
            budget_shown: shown.map(String::from),
            run: None,
            continuing: false,
            template: None,
            notebook_read: false,
            notebook_write: false,
            reflect: false,
            json: false,
            part: None,
            goal: None,
        }
    }

    /// The `player-2` user prompt names a step count only when the run shows its budget (design D13); under `hidden`, and with no
    /// setting given, it names no number and no end.
    #[test]
    fn the_step_count_is_named_only_when_the_budget_is_shown() {
        for shown in [None, Some("hidden")] {
            let u = render(&args(shown)).unwrap().user;
            assert_eq!(u, PLAY_HIDDEN, "{shown:?}");
            assert!(
                !u.contains("25") && !u.contains("steps") && !u.contains("ends"),
                "{u}"
            );
        }
        for shown in ["start", "every_step"] {
            assert_eq!(
                render(&args(Some(shown))).unwrap().user,
                "Play about 25 steps; the session ends after the last one.",
                "{shown}"
            );
        }
        let r = render(&args(Some("hidden"))).unwrap();
        assert!(!r.system.contains("25"));
    }

    /// A run with a goal: its line is the user prompt, whatever the run shows of its budget.
    #[test]
    fn a_goal_takes_the_place_of_playing_as_far_as_you_can() {
        for shown in ["hidden", "start"] {
            assert_eq!(
                render(&PromptArgs {
                    goal: Some("Goal: win.".into()),
                    ..args(Some(shown))
                })
                .unwrap()
                .user,
                "Goal: win."
            );
        }
    }

    /// A template id identifies one text: ids are unique, no two ids share a text, and no other source file carries a copy
    /// of a template's opening line (the inline copy `play.rs` once held).
    #[test]
    fn no_template_id_maps_to_two_texts() {
        let ids: std::collections::BTreeSet<_> = TEMPLATES.iter().map(|t| t.0).collect();
        assert_eq!(ids.len(), TEMPLATES.len(), "an id is listed twice");
        let texts: std::collections::BTreeSet<_> = TEMPLATES.iter().map(|t| (t.1, t.2)).collect();
        assert_eq!(texts.len(), TEMPLATES.len(), "two ids name one text");
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for f in std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "rs") && !p.ends_with("prompt.rs"))
        {
            let src = std::fs::read_to_string(&f).unwrap();
            let src = src.split("#[cfg(test)]").next().unwrap();
            assert!(
                !src.contains("You are playing a video game"),
                "{}: a prompt text outside src/prompts/",
                f.display()
            );
        }
    }
}
