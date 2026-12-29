#!/usr/bin/env python3
"""Judge plugin for agentic CLIs: cli_judge.py <claude|codex> [extra cli args...] <input-dir> <out>"""
import os
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import common

TIMEOUT_S = 15 * 60


def main(argv):
    if len(argv) < 3 or argv[0] not in ("claude", "codex"):
        common.die("usage: cli_judge.py <claude|codex> [extra cli args...] <input-dir> <out>")
    cli, extra, indir, out = argv[0], argv[1:-2], argv[-2], argv[-1]
    model = os.environ.get("PLAYTRACE_JUDGE_MODEL")
    if cli == "claude":
        cmd = ["claude", "-p", "--output-format", "json", "--allowedTools", "Read"]
        if model:
            cmd += ["--model", model]
        cmd += extra
    else:
        cmd = ["codex", "exec", "--skip-git-repo-check", "--sandbox", "read-only"]
        if model:
            cmd += ["-m", model]
        cmd += extra + ["-"]
    try:
        p = subprocess.run(cmd, input=common.build_prompt(indir), capture_output=True, text=True, cwd=indir, timeout=TIMEOUT_S)
    except subprocess.TimeoutExpired:
        common.die(f"{cli} timed out after {TIMEOUT_S}s")
    except FileNotFoundError:
        common.die(f"`{cli}` not found on PATH")
    if p.returncode != 0:
        # Some CLIs print their error (e.g. an expired login) on stdout: show both tails.
        tail = (p.stderr.strip() or p.stdout.strip())[-400:]
        common.die(f"{cli} exited {p.returncode}: {tail}")
    common.finish(common.unwrap_cli_json(p.stdout, "judge", model or cli) if cli == "claude" else p.stdout, indir, out, model or cli)


if __name__ == "__main__":
    main(sys.argv[1:])
