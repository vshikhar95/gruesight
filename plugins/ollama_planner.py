#!/usr/bin/env python3
"""Planner plugin: ollama_planner.py <input.json> <output.json> (Ollama structured outputs: goal + summary)."""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import common

SYSTEM = "You are the planner for a game-playing agent. You see a text description of the game and decide what to do next. Be brief and concrete."
SCHEMA = {"type": "object", "properties": {"goal": {"type": "string"}, "summary": {"type": "string"}}, "required": ["goal", "summary"]}


def main(argv):
    if len(argv) != 2:
        common.die("usage: ollama_planner.py <input.json> <output.json>")
    try:
        res, used = common.ollama_chat(os.environ.get("GRUESIGHT_MODEL") or "qwen3-coder:30b", SYSTEM,
                                       common.planner_prompt(common.load(argv[0])), SCHEMA,
                                       {"temperature": 0.2, "num_predict": 300}, 180)
        goal, summary = res.get("goal"), res.get("summary")
        if not (isinstance(goal, str) and goal.strip() and isinstance(summary, str)):
            raise ValueError("missing goal/summary strings")
    except Exception as e:
        common.die(f"{type(e).__name__}: {e}"[:300].replace("\n", " "))
    common.write(argv[1], {"goal": goal.strip(), "summary": summary.strip(), "usage": used})


if __name__ == "__main__":
    main(sys.argv[1:])
