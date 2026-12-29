#!/usr/bin/env python3
"""Frame renderer for the playtrace core: render.py <run-dir> <ticks>. Stdlib only.

Replays the run through the adapter and asks it (perceive with a `render` path, adapter-only) for the game's own picture at each tick.
No contact sheet: --sheet is refused."""
import json, os, subprocess, sys


class Adapter:
    def __init__(self):
        run = os.path.join(os.path.dirname(os.path.abspath(__file__)), "run.sh")
        self.p = subprocess.Popen(["sh", run], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.n = 0

    def call(self, **req):
        self.n += 1
        self.p.stdin.write(json.dumps({"id": self.n, **req}) + "\n")
        self.p.stdin.flush()
        line = self.p.stdout.readline()
        r = json.loads(line) if line else {"error": "adapter died"}
        if "ok" not in r:
            raise RuntimeError("adapter: %s" % r)
        return r["ok"]


def main(run, spec):
    ticks = sorted({int(t) for t in spec.split(",")})
    out = os.path.join(os.path.abspath(run), "frames")
    os.makedirs(out, exist_ok=True)
    head = json.loads(open(os.path.join(run, "trace.jsonl")).readline())
    segs = [json.loads(l) for l in open(os.path.join(run, "inputs.jsonl")) if l.strip()]
    if ticks[-1] > sum(s["frames"] for s in segs):
        raise RuntimeError("tick %d is past the end of the run" % ticks[-1])
    a = Adapter()
    a.call(op="hello")
    a.call(op="reset", seed=head["seed"], start=head["start"], settings=head.get("settings") or {})
    cur = 0
    for s in segs + [{"buttons": [], "frames": 0}]:
        left = s["frames"]
        while True:
            while ticks and ticks[0] == cur:
                a.call(op="perceive", mode="blind", render=os.path.join(out, "%d.png" % ticks.pop(0)))
            if not left or not ticks:
                break
            n = min(left, ticks[0] - cur)
            a.call(op="step", buttons=s["buttons"], frames=n)
            cur, left = cur + n, left - n
    a.call(op="quit")


if __name__ == "__main__":
    try:
        if len(sys.argv) != 3:
            raise RuntimeError("usage: render.py <run-dir> <ticks> (no contact sheet)")
        main(sys.argv[1], sys.argv[2])
    except Exception as e:
        print("render failed: %s" % e, file=sys.stderr)
        sys.exit(1)
