//! The Claude Code plugin: manifest, marketplace, command and skill frontmatter, relative links, the flags the texts name, and the launcher.

use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");
const SKILL: &str = "skills/write-playtrace-adapter";

fn markdown(dir: &str) -> Vec<PathBuf> {
    let dir = Path::new(ROOT).join(dir);
    let mut out: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .collect();
    out.sort();
    out
}

fn frontmatter(path: &Path) -> serde_yaml_ng::Mapping {
    let text = fs::read_to_string(path).unwrap();
    let body = text
        .strip_prefix("---\n")
        .unwrap_or_else(|| panic!("{path:?}: no frontmatter"));
    let (yaml, _) = body
        .split_once("\n---\n")
        .unwrap_or_else(|| panic!("{path:?}: frontmatter is not closed"));
    serde_yaml_ng::from_str(yaml).unwrap_or_else(|e| panic!("{path:?}: {e}"))
}

fn assert_text(map: &serde_yaml_ng::Mapping, key: &str, path: &Path) {
    assert!(
        map.get(key)
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty()),
        "{path:?}: no {key}"
    );
}

#[test]
fn manifest_is_valid() {
    let text = fs::read_to_string(Path::new(ROOT).join(".claude-plugin/plugin.json")).unwrap();
    let manifest: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(manifest["name"], "playtrace");
    assert_eq!(manifest["license"], "Apache-2.0");
    assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));
    assert!(
        manifest["description"]
            .as_str()
            .is_some_and(|d| !d.is_empty())
    );
}

#[test]
fn marketplace_lists_the_plugin() {
    let text = fs::read_to_string(Path::new(ROOT).join(".claude-plugin/marketplace.json")).unwrap();
    let market: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        market["plugins"],
        serde_json::json!([{ "name": "playtrace", "source": "./" }])
    );
}

/// Codex looks for skills in `.agents/skills`; a link keeps one copy of them.
#[test]
fn codex_finds_the_skills() {
    let link = Path::new(ROOT).join(".agents/skills");
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("../skills"));
    assert!(link.join("write-playtrace-adapter/SKILL.md").is_file());
}

#[test]
fn frontmatter_parses() {
    let commands = markdown("commands");
    assert!(commands.len() >= 3, "{commands:?}");
    for path in commands {
        assert_text(&frontmatter(&path), "description", &path);
    }
    let skill = Path::new(ROOT).join(SKILL).join("SKILL.md");
    let map = frontmatter(&skill);
    assert_text(&map, "name", &skill);
    assert_text(&map, "description", &skill);
}

#[test]
fn relative_links_resolve() {
    let mut files = markdown("commands");
    files.extend(markdown(SKILL));
    files.extend(markdown(&format!("{SKILL}/references")));
    let (mut checked, mut broken) = (0, vec![]);
    for file in &files {
        let text = fs::read_to_string(file).unwrap();
        for event in Parser::new(&text) {
            let Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) = event
            else {
                continue;
            };
            if dest_url.contains("://") {
                continue;
            }
            checked += 1;
            // Anchors are not checked (none are used); add a slugger if anchors are introduced.
            if dest_url.starts_with('/')
                || dest_url.contains('#')
                || !file.parent().unwrap().join(&*dest_url).is_file()
            {
                broken.push(format!("{}: {dest_url}", file.display()));
            }
        }
    }
    assert!(
        files.len() >= 10 && checked >= 20,
        "only {} files and {checked} links found",
        files.len()
    );
    assert!(broken.is_empty(), "{broken:#?}");
}

/// The help of every subcommand, asked once each: the words after `playtrace` to its help text.
struct Help(HashMap<Vec<String>, Option<String>>);

impl Help {
    fn try_of(&mut self, path: &[String]) -> Option<&str> {
        self.0
            .entry(path.to_vec())
            .or_insert_with(|| {
                let out = Command::new(env!("CARGO_BIN_EXE_playtrace"))
                    .args(path)
                    .arg("--help")
                    .output()
                    .unwrap();
                out.status
                    .success()
                    .then(|| String::from_utf8(out.stdout).unwrap())
            })
            .as_deref()
    }

    fn of(&mut self, path: &[String]) -> &str {
        self.try_of(path)
            .unwrap_or_else(|| panic!("{path:?}: --help failed"))
    }

    fn subcommands(&mut self, path: &[String]) -> Vec<String> {
        let help = self.of(path);
        let Some((_, list)) = help.split_once("\nCommands:\n") else {
            return vec![];
        };
        list.lines()
            .take_while(|l| !l.is_empty())
            .filter_map(|l| l.strip_prefix("  ")?.split_whitespace().next())
            .filter(|c| *c != "help")
            .map(String::from)
            .collect()
    }

    fn exists(&mut self, path: &[String], word: &str, allow_hidden: bool) -> bool {
        if self.subcommands(path).iter().any(|c| c == word) {
            return true;
        }
        if !allow_hidden
            || !path.is_empty()
            || !word.starts_with(|c: char| c.is_ascii_lowercase())
            || !word
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return false;
        }
        self.try_of(&[word.to_string()]).is_some()
    }
}

fn flags(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for word in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_')) {
        if word
            .strip_prefix("--")
            .is_some_and(|w| w.starts_with(|c: char| c.is_ascii_lowercase()))
        {
            out.insert(word.to_string());
        }
    }
    out
}

/// The playtrace commands in one line of code: (subcommand path, flags). A line may start at the subcommand (`lint --stress`).
fn commands(line: &str, help: &mut Help) -> Vec<(Vec<String>, BTreeSet<String>)> {
    let mut found = vec![];
    for part in line.split(['|', ';', '&', '#']) {
        let words: Vec<&str> = part.split_whitespace().collect();
        let named = words
            .iter()
            .position(|w| *w == "playtrace" || w.ends_with("/playtrace"));
        let rest = &words[named.map_or(0, |i| i + 1)..];
        let mut path: Vec<String> = vec![];
        for word in rest {
            if !help.exists(&path, word, named.is_some()) {
                break;
            }
            path.push(word.to_string());
        }
        if !path.is_empty() {
            found.push((path, flags(&rest.join(" "))));
        } else if named.is_some()
            && rest
                .first()
                .is_some_and(|w| w.starts_with(|c: char| c.is_ascii_lowercase()))
        {
            found.push((vec![rest[0].to_string()], BTreeSet::new())); // an unknown subcommand: the caller reports it
        }
    }
    found
}

#[test]
fn every_flag_the_texts_name_exists() {
    let mut help = Help(HashMap::new());
    let top = help.subcommands(&[]);
    assert!(top.len() > 20, "{top:?}");
    let mut files = markdown("commands");
    files.extend(markdown(SKILL));
    files.extend(markdown(&format!("{SKILL}/references")));
    files.extend(
        ["README.md", "docs/quickstart.md", "docs/reference.md"].map(|f| Path::new(ROOT).join(f)),
    );
    let (mut checked, mut bad) = (0, vec![]);
    for file in &files {
        let text = fs::read_to_string(file).unwrap();
        let (mut block, mut code) = (false, vec![]);
        for event in Parser::new(&text) {
            match event {
                Event::Start(Tag::CodeBlock(_)) => block = true,
                Event::End(TagEnd::CodeBlock) => block = false,
                Event::Text(t) if block => code.push(t.replace("\\\n", " ")),
                Event::Code(t) => code.push(t.to_string()),
                _ => {}
            }
        }
        for line in code.iter().flat_map(|c| c.lines()) {
            for (path, named) in commands(line, &mut help) {
                if help.try_of(&path[..1]).is_none() {
                    bad.push(format!(
                        "{}: no subcommand {:?} in `{line}`",
                        file.display(),
                        path[0]
                    ));
                    continue;
                }
                let mut known = flags(help.of(&path));
                if path == ["act"] {
                    known.extend(
                        [
                            "--max",
                            "--until",
                            "--press",
                            "--release",
                            "--wait-max",
                            "--mash",
                        ]
                        .map(String::from),
                    ); // the player's command language (src/command.rs), not options of `act`
                }
                if line == "new --from <run>@<tick>" {
                    continue; // the reference names it to say it does not exist
                }
                for flag in named {
                    checked += 1;
                    if !known.contains(&flag) {
                        bad.push(format!(
                            "{}: `playtrace {}` has no {flag} in `{line}`",
                            file.display(),
                            path.join(" ")
                        ));
                    }
                }
            }
        }
    }
    assert!(checked >= 40, "only {checked} flags found");
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The launcher in an installed copy of the plugin (no target/ folder) with a release folder that holds a stand-in binary.
#[test]
fn launcher_installs_the_pinned_release() {
    let dir = tempfile::tempdir().unwrap();
    let (plugin, releases, cache) = (
        dir.path().join("plugin"),
        dir.path().join("releases"),
        dir.path().join("cache"),
    );
    for d in ["bin", ".claude-plugin"] {
        fs::create_dir_all(plugin.join(d)).unwrap();
    }
    for f in ["bin/playtrace", ".claude-plugin/plugin.json"] {
        fs::copy(Path::new(ROOT).join(f), plugin.join(f)).unwrap();
    }
    let run = || -> Output {
        Command::new(plugin.join("bin/playtrace"))
            .args(["say", "two words"])
            .env(
                "PLAYTRACE_RELEASES",
                format!("file://{}", releases.display()),
            )
            .env("XDG_CACHE_HOME", &cache)
            .output()
            .unwrap()
    };
    let err = |o: &Output| String::from_utf8_lossy(&o.stderr).to_string();

    let none = run();
    assert!(
        !none.status.success() && err(&none).contains("cannot download"),
        "{}",
        err(&none)
    );

    // the names the release workflow builds, taken from the workflow itself
    let workflow =
        fs::read_to_string(Path::new(ROOT).join(".github/workflows/release.yml")).unwrap();
    let targets: Vec<&str> = workflow
        .lines()
        .filter_map(|l| l.split_once("target: ")?.1.split_whitespace().next())
        .filter(|t| !t.starts_with('$'))
        .collect();
    assert_eq!(targets.len(), 4, "{targets:?}");
    let version = releases.join(format!("v{}", env!("CARGO_PKG_VERSION")));
    fs::create_dir_all(&version).unwrap();
    let sh = |script: &str| {
        assert!(
            Command::new("sh")
                .args(["-ec", script])
                .current_dir(&version)
                .status()
                .unwrap()
                .success()
        )
    };
    fs::write(
        version.join("playtrace"),
        "#!/bin/sh\nprintf 'stand-in:%s:%s' \"$1\" \"$2\"\n",
    )
    .unwrap();
    sh(&format!(
        "chmod +x playtrace; for t in {}; do tar -czf playtrace-$t.tar.gz playtrace; done",
        targets.join(" ")
    ));

    sh("for f in *.tar.gz; do echo \"0000  $f\"; done > SHA256SUMS");
    let wrong = run();
    assert!(
        !wrong.status.success() && err(&wrong).contains("does not match its checksum"),
        "{}",
        err(&wrong)
    );

    sh("shasum -a 256 *.tar.gz > SHA256SUMS");
    let first = run();
    assert_eq!(
        String::from_utf8_lossy(&first.stdout),
        "stand-in:say:two words",
        "{}",
        err(&first)
    );
    fs::remove_dir_all(&releases).unwrap();
    let second = run(); // from the cache: the releases are gone
    assert_eq!(
        String::from_utf8_lossy(&second.stdout),
        "stand-in:say:two words",
        "{}",
        err(&second)
    );
    assert!(second.stderr.is_empty(), "{}", err(&second));
    let left: Vec<_> = fs::read_dir(cache.join("playtrace-bin"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(
        left.len(),
        1,
        "a failed download left files behind: {left:?}"
    );
}
