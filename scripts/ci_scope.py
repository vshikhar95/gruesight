#!/usr/bin/env python3
"""Which checks a change needs. CI runs this on a pull request; on main it is not asked, and everything runs.

usage: git diff --name-only --no-renames BASE HEAD | scripts/ci_scope.py     prints `rust=all|texts|none`, `python=true|false`, `pipeline=true|false` and `pins=true|false`

  rust      all: cargo test and lint. texts: only the two test files that read the README, skills, commands, adapters and the relay (tests/plugin.rs, tests/doctor.rs). none: neither.
  python    make test-python (the pytest suite)
  pipeline  the relay, quickstart, MLflow and LangChain tests
  pins      the recorded tree hash of every adapter
A path that no rule names needs everything, so a new folder is safe until someone adds it here.
"""
import re
import sys

ALL = {"rust", "python", "pipeline", "pins"}
RULES = [  # the first pattern that matches the start of the path decides
    (r"reports/.*notebooks[^/]*/", ALL),  # src/store/notes.rs reads the notebooks in reports/
    (r"docs/(quickstart|reference)\.md$", {"texts"}),  # tests/plugin.rs checks their commands
    (r"docs/|reports/|\.claude/|\.github/ISSUE_TEMPLATE/|LICENSES/|(AGENTS\.md|judges/README\.md|LICENSE|NOTICE|CONTRIBUTING\.md|about\.toml|GLOSSARY\.md|PROTOCOL\.md|REUSE\.toml|\.gitignore|\.git-blame-ignore-revs)$", set()),
    (r"rustfmt\.toml$", {"rust"}),
    (r"scripts/(test_)?(sdlpop_\w+|ci_scope|agent_post_check)\.py$", {"python"}),
    (r"README\.md$|skills/|commands/|\.claude-plugin/|\.agents/|bin/playtrace$", {"texts"}),
    (r"adapters/", {"texts", "pins"}),
    (r"scripts/stage_c/", {"python", "pipeline", "texts"}),  # tests/doctor.rs looks for the relay and its Python
    (r"scripts/(test_)?mlflow_export\.py$|note-methods/|players/(claude|codex|langchain|tool-loop)/|experiments/quickstart/", {"python", "pipeline"}),
    (r"pyproject\.toml$|uv\.lock$|\.python-version$|pytest\.ini$", {"python", "pipeline", "texts"}),
]


def scope(paths):
    needs = set() if paths else set(ALL)  # an empty list means that the diff went wrong
    for p in paths:
        needs |= next((n for pattern, n in RULES if re.match(pattern, p)), ALL)
    return {
        "rust": "all" if "rust" in needs else "texts" if "texts" in needs else "none",
        "python": str("python" in needs).lower(),
        "pipeline": str("pipeline" in needs).lower(),
        "pins": str("pins" in needs).lower(),
    }


if __name__ == "__main__":
    for k, v in scope(sys.stdin.read().splitlines()).items():
        print(f"{k}={v}")
