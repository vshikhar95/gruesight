#!/usr/bin/env python3
"""Planner plugin that always answers with the goal it was started with: fixed_goal.py "<goal>" <input.json> <output.json>.
For `playtrace autoplay` runs where only the policy should decide: a policy is told a goal only by a planner."""
import json
import sys

if __name__ == "__main__":
    if len(sys.argv) != 4:
        sys.exit('usage: fixed_goal.py "<goal>" <input.json> <output.json>')
    with open(sys.argv[3], "w", encoding="utf-8") as f:
        json.dump({"goal": sys.argv[1], "summary": ""}, f)
