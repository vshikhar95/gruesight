//! Fact channels: which facts reach the player. This module holds the
//! `told` filter, `--facts`, the genre primer and the lint helpers for `told:` tags. The EXPERIENCE
//! lines are `experience.rs`; the notebook is `notebook.rs`.

use crate::protocol::*;
use anyhow::{Result, bail};

/// The genre primer (11): one fixed sentence for the `platformer/0` profile, no numbers (a unit test
/// checks), the same for every game, tagged `profile` (never authored by an adapter).
pub const PRIMER: &str =
    "In platformers, holding jump longer usually goes higher; try things to learn the controls.";
pub const PRIMER_TAG: &str = "profile";
pub const PROFILE: &str = "platformer/0";

/// An adapter tags told text with this exact, case-sensitive prefix (11.1).
pub const TOLD: &str = "told: ";
/// Oracle text (not built in this slice): never shown, since `--facts oracle` does not exist yet.
pub const SIMULATED: &str = "simulated: ";

/// The experimental flight kinds (11.3). They are not standard kinds; consumers that track progress
/// leave them out.
pub const EXPERIENCE_KINDS: [&str; 3] = ["takeoff", "apex", "land"];

pub fn is_experience_kind(k: &str) -> bool {
    EXPERIENCE_KINDS.contains(&k)
}

pub fn is_told(s: &str) -> bool {
    s.starts_with(TOLD)
}

/// Which channels are on. The genre primer is not a switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    pub told: bool,
    pub experience: bool,
    /// Told perception lines (`rule: told:`) are shown with told. False when `--told-file` replaced the told
    /// text: the adapter's own told lines would state the true numbers next to the replaced hints.
    pub told_lines: bool,
}

impl Facts {
    /// A run recorded before channels existed: shows everything it ever showed, no EXPERIENCE.
    pub const LEGACY: Facts = Facts {
        told: true,
        experience: false,
        told_lines: true,
    };

    /// The table in 11: told is on only in assisted, and not under `--strict` (strict hides hints anyway).
    pub fn default_for(mode: Mode, strict: bool) -> Facts {
        Facts {
            told: mode == Mode::Assisted && !strict,
            experience: true,
            told_lines: true,
        }
    }

    /// `--facts told|experience|none` (a comma list). `told` and `experience` are the channels that are
    /// on; a list without `told` has told off, and experience stays on unless the value is `none`.
    /// `oracle` is not built yet.
    pub fn parse(spec: &str) -> Result<Facts> {
        let (mut told, mut none, mut any) = (false, false, false);
        for t in spec.split(',').map(str::trim).filter(|t| !t.is_empty()) {
            any = true;
            match t {
                "told" => told = true,
                "experience" => {}
                "none" => none = true,
                "oracle" => bail!("--facts oracle is not built yet"),
                _ => bail!("unknown fact channel {t:?}; use told, experience or none"),
            }
        }
        if !any || (none && told) {
            bail!("--facts takes told, experience or none (a comma list; none excludes the rest)");
        }
        Ok(Facts {
            told,
            experience: !none,
            told_lines: true,
        })
    }

    /// The names recorded in `Header.facts` and the config segment.
    pub fn names(self) -> Vec<String> {
        [(self.experience, "experience"), (self.told, "told")]
            .into_iter()
            .filter(|(on, _)| *on)
            .map(|(_, n)| n.to_string())
            .collect()
    }

    pub fn from_names(names: &[String]) -> Facts {
        let has = |n: &str| names.iter().any(|x| x == n);
        Facts {
            told: has("told"),
            experience: has("experience"),
            told_lines: true,
        }
    }

    /// The header's recorded facts, else legacy. Read through `RunSettings`, the one reader of a run's settings.
    pub fn of(h: &Header) -> Facts {
        crate::settings::RunSettings::of(h).facts
    }

    /// The header's recorded facts, else legacy (`RunSettings::of` only).
    pub(crate) fn recorded(h: &Header) -> Facts {
        Facts {
            told_lines: h.told_override.is_none(),
            ..h.facts.as_deref().map_or(Facts::LEGACY, Facts::from_names)
        }
    }
}

/// How many `hint:` lines reach the agent (1.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hints {
    None,
    /// Authored hints without a `told: ` tag.
    Untagged,
    All,
}

/// What a (mode, strict, facts) triple lets through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channels {
    pub hints: Hints,
    pub told_lines: bool,
    pub experience: bool,
    /// The note channel set (2.2): `authored`, `told`, `assisted`; experience is excluded (it is the agent's own play).
    pub set: Vec<&'static str>,
}

/// The one function behind the 1.6 table. Pure and total: the rejections of nonsense combinations are `check_new`,
/// applied only when a run uses the new settings (v1's `new --strict --facts told` stays accepted).
pub fn effective(mode: Mode, strict: bool, facts: &Facts) -> Channels {
    let hints = match (strict, facts.told) {
        (true, _) => Hints::None,
        (false, true) => Hints::All,
        (false, false) => Hints::Untagged,
    };
    let mut set = vec![];
    if !strict {
        set.push("authored");
    }
    if facts.told {
        set.push("told");
    }
    if mode == Mode::Assisted {
        set.push("assisted");
    }
    Channels {
        hints,
        told_lines: facts.told && facts.told_lines,
        experience: facts.experience,
        set,
    }
}

/// Rejections for runs that use the new settings: strict with told, `--told-file` with told off, an
/// experience window with experience off.
pub fn check_new(
    strict: bool,
    facts: &Facts,
    told_file: bool,
    window: Option<Window>,
) -> Result<()> {
    if strict && facts.told {
        bail!("strict hides every authored line, so it cannot be combined with the told channel");
    }
    if told_file && !facts.told {
        bail!(
            "--told-file needs the told channel (facts including told): the file's lines would be recorded but invisible"
        );
    }
    if window == Some(Window::Fork) && !facts.experience {
        bail!("window=fork needs the experience channel: with experience off it would do nothing");
    }
    Ok(())
}

/// How the agent sees a perception: strict filtering and the fact channels that are on.
#[derive(Debug, Clone, Copy)]
pub struct View {
    pub strict: bool,
    pub facts: Facts,
}

impl View {
    pub fn new(strict: bool, facts: Facts) -> View {
        View { strict, facts }
    }

    /// The run's own view: strict if the run or the call says so, the recorded facts unless `--facts` overrides them.
    pub fn of_run(h: &Header, strict: bool, facts_flag: Option<&str>) -> Result<View> {
        crate::settings::RunSettings::of(h).view(strict, facts_flag)
    }

    /// Everything shown, no EXPERIENCE: the pre-channels behaviour.
    #[cfg(test)]
    pub fn open(strict: bool) -> View {
        View {
            strict,
            facts: Facts::LEGACY,
        }
    }

    pub fn told(&self) -> bool {
        self.facts.told
    }

    /// Whether the adapter's told perception lines show.
    pub fn told_lines(&self) -> bool {
        self.facts.told && self.facts.told_lines
    }
}

/// Hints (`hello.hints`) the agent sees: authored by definition, so none under strict; `told: ` ones only with told.
pub fn visible_hints<'a>(hints: &'a [String], v: &View) -> Vec<&'a String> {
    if v.strict {
        return vec![];
    }
    hints.iter().filter(|h| v.told() || !is_told(h)).collect()
}

/// `new --told-file`: replace the adapter's `told:` hints by the file's non-empty lines (tagged `told: ` when
/// they are not yet), at the position of the first told hint. Returns the hints to record and the header tag.
/// Without a file the adapter's hints are returned unchanged.
pub fn override_told(hints: &[String], file: Option<&[u8]>) -> (Vec<String>, Option<ToldOverride>) {
    let Some(bytes) = file else {
        return (hints.to_vec(), None);
    };
    let new: Vec<String> = String::from_utf8_lossy(bytes)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            if is_told(l) {
                l.to_string()
            } else {
                format!("{TOLD}{l}")
            }
        })
        .collect();
    let at = hints.iter().position(|h| is_told(h)).unwrap_or(hints.len());
    let mut out: Vec<String> = hints[..at].to_vec();
    out.extend(new.iter().cloned());
    out.extend(hints[at..].iter().filter(|h| !is_told(h)).cloned());
    let tag = ToldOverride {
        sha256: crate::notebook::sha_hex(bytes),
        lines: new.len(),
    };
    (out, Some(tag))
}

/// The hints a run shows: the header's (which carry a `--told-file` override), else the adapter's.
pub fn run_hints<'a>(h: &'a Header, hello: &'a Hello) -> &'a [String] {
    if h.hints.is_empty() {
        &hello.hints
    } else {
        &h.hints
    }
}

/// The `new` preamble lines that also belong in `help` for a run that never printed them (a fork or resume):
/// visible hints, then the genre primer.
pub fn preamble(h: &Header, hello: &Hello, v: &View) -> Vec<String> {
    let mut out: Vec<String> = visible_hints(run_hints(h, hello), v)
        .into_iter()
        .map(|x| format!("hint: {x}"))
        .collect();
    if let Some(p) = primer(h) {
        out.push(format!("primer [{PRIMER_TAG}]: {p}"));
    }
    out
}

/// A perception line the told filter hides: its `rule` starts `told:`.
pub fn line_is_told(l: &Line) -> bool {
    l.rule
        .as_deref()
        .is_some_and(|r| r.starts_with(TOLD.trim_end()))
}

/// The profile of a new run: the explicit `profile` key of gruesight.toml, else `platformer/0` when the
/// adapter declares the flight kinds that EXPERIENCE reads.
pub fn infer_profile(explicit: Option<&str>, kinds: &[EventKindDecl]) -> Option<String> {
    match explicit {
        Some("none") => None,
        Some(p) => Some(p.to_string()),
        None => declares_flights(kinds).then(|| PROFILE.to_string()),
    }
}

pub fn declares_flights(kinds: &[EventKindDecl]) -> bool {
    ["takeoff", "land"]
        .iter()
        .all(|k| kinds.iter().any(|d| d.kind == *k))
}

/// The primer text for a run, if its profile has one.
pub fn primer(h: &Header) -> Option<&'static str> {
    (h.profile.as_deref() == Some(PROFILE)).then_some(PRIMER)
}

// ---------------------------------------------------------------- lint helpers

/// Words that make a number a world fact: units and physics words (11.1, "untagged hint").
const UNITS: [&str; 9] = [
    "tile", "tiles", "px", "pixel", "pixels", "frame", "frames", "s", "seconds",
];
const PHYSICS: [&str; 5] = ["jump", "rise", "speed", "fall", "gravity"];

/// An untagged hint with a digit next to a unit word or near a physics word.
pub fn untagged_number(hint: &str) -> bool {
    if is_told(hint) || hint.starts_with(SIMULATED) {
        return false;
    }
    let words: Vec<String> = hint
        .to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '.'))
        .map(|w| w.trim_matches('.').to_string())
        .filter(|w| !w.is_empty())
        .collect();
    let split = |w: &str| -> (String, String) {
        let n = w
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(w.len());
        (w[..n].to_string(), w[n..].to_string())
    };
    words.iter().enumerate().any(|(i, w)| {
        let (num, tail) = split(w);
        if num.is_empty() || !num.chars().any(|c| c.is_ascii_digit()) {
            return false;
        }
        // "16px" (unit glued on) or "16 tiles" (next word)
        let unit = |u: &str| UNITS.contains(&u);
        let glued = !tail.is_empty() && unit(&tail);
        let next = words.get(i + 1).is_some_and(|n| unit(n));
        let physics = (i.saturating_sub(2)..=(i + 2).min(words.len() - 1))
            .any(|j| PHYSICS.contains(&words[j].as_str()));
        glued || next || physics
    })
}

/// `Some(prefix)` when `s` begins with a near miss of a closed-set prefix (`told:`, `simulated:`): wrong case,
/// a space before the colon or a leading space, a missing space after the colon, or one typo in the word.
pub fn near_miss(s: &str) -> Option<&'static str> {
    if is_told(s) || s.starts_with(SIMULATED) {
        return None;
    }
    let head = s
        .split(':')
        .next()
        .filter(|h| h.len() < s.len() && h.chars().count() <= 12)?;
    let word = head.trim().to_lowercase();
    for p in ["told", "simulated"] {
        if edit_distance_le1(&word, p) {
            return Some(if p == "told" { "told: " } else { "simulated: " });
        }
    }
    None
}

fn edit_distance_le1(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a == b {
        return true;
    }
    match a.len().cmp(&b.len()) {
        std::cmp::Ordering::Equal => a.iter().zip(&b).filter(|(x, y)| x != y).count() == 1,
        std::cmp::Ordering::Less => (0..b.len()).any(|i| {
            b.iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, c)| c)
                .eq(a.iter())
        }),
        std::cmp::Ordering::Greater => (0..a.len()).any(|i| {
            a.iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, c)| c)
                .eq(b.iter())
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primer_has_no_number() {
        assert!(!PRIMER.chars().any(|c| c.is_ascii_digit()));
    }

    #[test]
    fn facts_parse_and_defaults() {
        assert_eq!(
            Facts::default_for(Mode::Blind, false),
            Facts {
                told: false,
                experience: true,
                told_lines: true
            }
        );
        assert_eq!(
            Facts::default_for(Mode::Assisted, false),
            Facts {
                told: true,
                experience: true,
                told_lines: true
            }
        );
        assert_eq!(
            Facts::default_for(Mode::Assisted, true),
            Facts {
                told: false,
                experience: true,
                told_lines: true
            }
        );
        assert_eq!(
            Facts::parse("told").unwrap(),
            Facts {
                told: true,
                experience: true,
                told_lines: true
            }
        );
        assert_eq!(
            Facts::parse("none").unwrap(),
            Facts {
                told: false,
                experience: false,
                told_lines: true
            }
        );
        assert!(!Facts::parse("experience").unwrap().told);
        assert!(
            Facts::parse("oracle").is_err()
                && Facts::parse("none,told").is_err()
                && Facts::parse("").is_err()
        );
        assert_eq!(
            Facts::from_names(&Facts::parse("told").unwrap().names()),
            Facts {
                told: true,
                experience: true,
                told_lines: true
            }
        );
    }

    #[test]
    fn effective_channels_follow_the_table_and_the_new_rejections_are_separate() {
        let f = |told| Facts {
            told,
            experience: true,
            told_lines: true,
        };
        let ch = |m, s, t| effective(m, s, &f(t));
        assert_eq!(
            (
                ch(Mode::Blind, true, false).hints,
                ch(Mode::Blind, true, false).set
            ),
            (Hints::None, vec![])
        );
        assert_eq!(
            (
                ch(Mode::Blind, false, false).hints,
                ch(Mode::Blind, false, false).set
            ),
            (Hints::Untagged, vec!["authored"])
        );
        assert_eq!(ch(Mode::Blind, false, true).set, vec!["authored", "told"]);
        assert_eq!(ch(Mode::Assisted, true, false).set, vec!["assisted"]);
        assert_eq!(
            ch(Mode::Assisted, false, false).set,
            vec!["authored", "assisted"]
        );
        let all = ch(Mode::Assisted, false, true);
        assert_eq!(
            (all.hints, all.set, all.told_lines),
            (Hints::All, vec!["authored", "told", "assisted"], true)
        );
        assert!(!effective(Mode::Blind, false, &Facts::parse("none").unwrap()).experience);
        assert!(
            check_new(true, &f(true), false, None).is_err(),
            "strict + told"
        );
        assert!(
            check_new(false, &f(false), true, None).is_err(),
            "told-file with told off"
        );
        assert!(
            check_new(
                false,
                &Facts::parse("none").unwrap(),
                false,
                Some(Window::Fork)
            )
            .is_err(),
            "fork window without experience"
        );
        assert!(check_new(false, &f(true), true, Some(Window::Fork)).is_ok());
    }

    #[test]
    fn near_misses_and_untagged_numbers() {
        for bad in [
            "Told: x", " told: x", "told : x", "tolld: x", "told:x", "TOLD: x",
        ] {
            assert!(near_miss(bad).is_some(), "{bad}");
        }
        for ok in [
            "told: x",
            "tool: x",
            "Dialogue: press jump",
            "Quote: standing",
            "hello there",
        ] {
            assert!(near_miss(ok).is_none(), "{ok}");
        }
        assert!(untagged_number(
            "the hero moves 2 px per frame while right is held"
        ));
        assert!(untagged_number("a full jump rises 3 tiles"));
        assert!(untagged_number("jump height 4"));
        assert!(untagged_number("walk 16px"));
        assert!(!untagged_number("told: a full jump rises 3 tiles"));
        assert!(untagged_number(
            "50 ticks per second; `wait 1` is 50 frames."
        )); // "50 frames": a number next to a unit
        assert!(!untagged_number("Doors: stand in front and press down."));
    }
}
