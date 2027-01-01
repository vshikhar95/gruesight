#!/usr/bin/env python3
"""Planner plugin for agentic CLIs: cli_planner.py <claude|codex> [extra cli args...] <input.json> <output.json>"""
import os
import subprocess
import tempfile
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import common

TIMEOUT_S = 300


def main(argv):
    if len(argv) < 3 or argv[0] not in ("claude", "codex"):
        common.die("usage: cli_planner.py <claude|codex> [extra cli args...] <input.json> <output.json>")
    cli, extra, inp, out = argv[0], argv[1:-2], argv[-2], argv[-1]
    model = os.environ.get("GRUESIGHT_MODEL")
    if cli == "claude":
        cmd = ["claude", "-p", "--output-format", "json", "--tools", ""]
        if model:
            cmd += ["--model", model]
        cmd += extra
    else:
        cmd = ["codex", "exec", "--skip-git-repo-check", "--sandbox", "read-only"]
        if model:
            cmd += ["-m", model]
        cmd += extra + ["-"]
    try:
        prompt = "You are the planner for a game-playing agent.\n\n" + common.planner_prompt(common.load(inp))
        # Planning needs no files or tools: run from an empty temp dir (claude also gets --tools "";
        # codex's read-only sandbox can still read cwd) with only the env the CLIs need to log in.
        keep = ("PATH", "HOME", "USER", "LANG", "TERM", "TMPDIR", "CODEX_HOME", "CLAUDE_CONFIG_DIR")
        env = {k: v for k, v in os.environ.items() if k in keep}
        with tempfile.TemporaryDirectory(prefix="gruesight-planner-") as empty:
            p = subprocess.run(cmd, input=prompt, capture_output=True, text=True, timeout=TIMEOUT_S, cwd=empty, env=env)
    except subprocess.TimeoutExpired:
        common.die(f"{cli} timed out after {TIMEOUT_S}s")
    except FileNotFoundError:
        common.die(f"`{cli}` not found on PATH")
    except Exception as e:
        common.die(f"{type(e).__name__}: {e}"[:300])
    if p.returncode != 0:
        common.die(f"{cli} exited {p.returncode}: {(p.stderr.strip() or p.stdout.strip())[-300:]}".replace("\n", " "))
    r = common.extract_json(common.unwrap_cli_json(p.stdout, "planner", model or cli) if cli == "claude" else p.stdout, "goal")
    if not r or not isinstance(r["goal"], str):
        common.die("no JSON object with a \"goal\" key in the model output")
    common.write(out, {"goal": r["goal"].strip(), "summary": str(r.get("summary", "")).strip(),
                       "usage": common.cli_usage(p.stdout) if cli == "claude" else {}})


if __name__ == "__main__":
    main(sys.argv[1:])
