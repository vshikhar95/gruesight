#!/usr/bin/env python3
"""Which checks a change needs. CI runs this on a pull request; on main it is not asked, and everything runs.

usage: git diff --name-only --no-renames BASE HEAD | scripts/ci_scope.py     prints `rust=all|texts|none`, `pipeline=true|false` and `pins=true|false`

  rust      all: cargo test and clippy. texts: only the two test files that read the README, skills, commands, adapters and the relay (tests/plugin.rs, tests/doctor.rs). none: neither.
  pipeline  the relay, quickstart, MLflow and LangChain tests
  pins      the recorded tree hash of every adapter
The Python suite has no entry: it always runs, because its tests read files from several folders.
A path that no rule names needs everything, so a new folder is safe until someone adds it here.
"""
import re
import sys

ALL = {"rust", "pipeline", "pins"}
RULES = [  # the first pattern that matches the start of the path decides
    (r"reports/.*notebooks[^/]*/", ALL),  # src/store/notes.rs reads the notebooks in reports/
    (r"docs/(quickstart|reference)\.md$", {"texts"}),  # tests/plugin.rs checks their commands
    (r"docs/|reports/|\.claude/|LICENSES/|(LICENSE|NOTICE|CONTRIBUTING\.md|about\.toml|GLOSSARY\.md|PROTOCOL\.md|REUSE\.toml|\.gitignore)$", set()),
    (r"scripts/(test_)?sdlpop_\w+\.py$", set()),  # Python only
    (r"README\.md$|skills/|commands/|\.claude-plugin/|\.agents/|bin/playtrace$", {"texts"}),
    (r"adapters/", {"texts", "pins"}),
    (r"scripts/stage_c/", {"pipeline", "texts"}),  # tests/doctor.rs looks for the relay and its Python
    (r"scripts/(test_)?mlflow_export\.py$|note-methods/|players/(claude|codex|langchain|tool-loop)/|experiments/quickstart/", {"pipeline"}),
    (r"pyproject\.toml$|uv\.lock$|\.python-version$|pytest\.ini$", {"pipeline", "texts"}),
]


def scope(paths):
    needs = set() if paths else set(ALL)  # an empty list means that the diff went wrong
    for p in paths:
        needs |= next((n for pattern, n in RULES if re.match(pattern, p)), ALL)
    return {"rust": "all" if "rust" in needs else "texts" if "texts" in needs else "none",
            "pipeline": str("pipeline" in needs).lower(), "pins": str("pins" in needs).lower()}


if __name__ == "__main__":
    for k, v in scope(sys.stdin.read().splitlines()).items():
        print(f"{k}={v}")
