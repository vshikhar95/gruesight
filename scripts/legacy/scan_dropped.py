#!/usr/bin/env python3
"""Flag runs whose EXPERIENCE line could have shown the pre-e8dedc9 bug (stdlib only).
usage: scan_dropped.py <run-dir> ...   -> one JSON line per run

Triggers (src/experience.rs before 5d28e5f):
  dropped  a jump flight with no apex and no land, closed by a later takeoff (death, pipe, level change): shown as a jump
           "held N frames: rose 0.0 tiles"
  bounce   a jump takeoff while jump was held from before the previous flight ended, where that flight had no land
           (a stomp bounce): it inherited the earlier press's hold
exposed = at least one act observation (wall.jsonl tick + frames) at or after the closing takeoff tick. Upper bound: the
line only shows flights in its recent window, so an exposed trigger may still have been off-screen.
"""
import json, sys

def jl(p):
    try: return [json.loads(l) for l in open(p) if l.strip()]
    except FileNotFoundError: return None

def scan(run):
    tr, inp, wall = jl(run + "/trace.jsonl"), jl(run + "/inputs.jsonl"), jl(run + "/wall.jsonl")
    if not tr or inp is None: return {"run": run, "error": "missing or empty trace/inputs"}
    held = [set()]
    for r in inp: held += [set(r["buttons"])] * r["frames"]
    ev = [e for e in tr if e.get("type") == "event"]
    to = sorted((e for e in ev if e["kind"] == "takeoff"), key=lambda e: e["tick"])
    apex = {e["data"]["flight"] for e in ev if e["kind"] == "apex"}
    land = {e["data"]["flight"] for e in ev if e["kind"] == "land"}
    obs = [w["tick"] + w.get("frames", 0) for w in (wall or [])]
    hits = []
    for a, b in zip(to, to[1:]):
        fa, fb = a["data"]["flight"], b["data"]["flight"]
        if a["data"].get("cause") == "jump" and fa not in apex and fa not in land:
            hits.append(("dropped", a["tick"], b["tick"]))
        if b["data"].get("cause") == "jump" and fa not in land:
            t = b["tick"]
            p = t
            while p - 1 >= 1 and p - 1 < len(held) and "jump" in held[p - 1]: p -= 1
            if p <= a["tick"] < t and "jump" in held[min(t, len(held) - 1)]:
                hits.append(("bounce", a["tick"], t))
    exposed = [h for h in hits if any(o >= h[2] for o in obs)]
    return {"run": run, "dropped": sum(h[0] == "dropped" for h in hits), "bounce": sum(h[0] == "bounce" for h in hits),
            "exposed": len(exposed), "first_exposed": exposed[0] if exposed else None}

if __name__ == "__main__":
    for r in sys.argv[1:]: print(json.dumps(scan(r.rstrip("/"))))
