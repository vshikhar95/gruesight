"""The hook that asks agents to say who they are (AGENTS.md)."""
import json
import subprocess
import sys
from pathlib import Path

import pytest

from agent_post_check import refusal

ROOT = Path(__file__).resolve().parent.parent
LINE = "Agent: Claude Code / some-model"


@pytest.mark.parametrize("command", [
    "gh issue comment 3 --body 'no line'",
    "gh issue create --title t --body 'text, then Agent: x / y'",
    "cd x && gh pr create --fill",
    "gh pr review 4 --approve",
    "gh pr edit 4 --body 'new'",
    "gh api repos/o/r/issues/3/comments -f body='no line'",
    "gh api -X PATCH repos/o/r/pulls/3 --input missing.json",
])
def test_a_post_without_the_line_is_refused(command):
    assert refusal(command)


@pytest.mark.parametrize("command", [
    f"gh issue comment 3 --body '{LINE}\n\ntext'",
    f"gh pr create --title t --body \"$(cat <<'EOF'\n{LINE}\nEOF\n)\"",
    f"gh api repos/o/r/issues/3/comments -f body='{LINE}'",
    "gh issue view 3",
    "gh pr edit 4 --add-label x",
    "gh api repos/o/r/issues/3/labels -f 'labels[]=agent:claude'",
    "gh api repos/o/r/issues/3",
    "git commit -m 'no line needed'",
])
def test_other_commands_pass(command):
    assert refusal(command) is None


@pytest.mark.parametrize("command", [
    "gh issue comment 3 --body-file b.md", "gh issue comment 3 -F b.md", "gh api repos/o/r/issues/3/comments -F body=@b.md",
])
def test_a_body_file_is_read(tmp_path, command):
    (tmp_path / "b.md").write_text("no line\n")
    assert refusal(command, tmp_path)
    (tmp_path / "b.md").write_text(f"<!-- header -->\n{LINE}\n")
    assert refusal(command, tmp_path) is None


def run(event):
    return subprocess.run([sys.executable, ROOT / "scripts" / "agent_post_check.py"], input=json.dumps(event), capture_output=True, text=True)


def test_claude_and_codex_are_blocked_by_exit_2():
    r = run({"tool_name": "Bash", "tool_input": {"command": "gh issue comment 1 --body x"}, "cwd": str(ROOT)})
    assert r.returncode == 2 and "AGENTS.md" in r.stderr
    assert run({"tool_name": "Bash", "tool_input": {"command": "ls"}}).returncode == 0


def test_antigravity_is_answered_on_stdout():
    ask = lambda c: json.loads(run({"toolCall": {"name": "run_command", "args": {"CommandLine": c}}}).stdout)
    assert ask("gh issue comment 1 --body x")["decision"] == "deny"
    assert ask("ls") == {}
