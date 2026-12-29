"""Mock autoplay planner for tests: mock_planner.py [flags] <input.json> <output.json>
Goal "walk right to the gate", or "jump the wall" once a fall event shows in the deltas.
Summary length is proportional to the number of deltas. Flags: --crash, --note TEXT (adds "note": TEXT once, on its first call:
a planner choosing to write to the notebook), --record (append every input to planner-inputs.jsonl next to the input file)."""
import json, sys

args = sys.argv[1:]
inp, out = args[-2], args[-1]
if "--crash" in args:
    print("mock planner crashing", file=sys.stderr)
    sys.exit(1)
d = json.load(open(inp))
failed = any(e.startswith("fall ") for x in d["deltas"] for e in x.get("events", []))
goal = "jump the wall" if failed else "walk right to the gate"
import os
if "--record" in args:
    open(os.path.join(os.path.dirname(inp), "planner-inputs.jsonl"), "a").write(json.dumps(d) + "\n")
reply = {"goal": goal, "summary": "seen " + "x" * len(d["deltas"])}
if "--note" in args and d["trigger"] == "start":
    reply["note"] = args[args.index("--note") + 1]
json.dump(reply, open(out, "w"))
