#!/usr/bin/env python3
"""Helper for player_cycle.sh (stdlib only).

  player_cycle_metrics.py plan <run>      -> prints "<mid_tick> <from>-<to> <frames-flag-or-empty>"
  player_cycle_metrics.py metrics <run> <cycle-env-json-path>   -> prints one JSON line
  player_cycle_metrics.py uniformity <run>                      -> near-uniform / decisiveness statistics of the policy's answers
  player_cycle_metrics.py agent <run> <cycle-env-json-path>     -> same for an act-driven (agent) run
"""
import json
import os
import re
import sys

LABEL_KEYS = ("challenge", "level", "scene", "place", "phase", "room", "name")


def load(run):
    header, events = None, []
    with open(os.path.join(run, "trace.jsonl"), encoding="utf-8") as f:
        for line in f:
            o = json.loads(line)
            if o.get("type") == "header" and header is None:
                header = o
            elif o.get("type") == "event":
                events.append(o)
    assert header and events is not None, "empty trace"
    return header, events


def end_tick(run):
    with open(os.path.join(run, "inputs.jsonl"), encoding="utf-8") as f:
        return sum(json.loads(line).get("frames", 0) for line in f if line.strip())


def std_map(header):
    return {e["kind"]: e.get("standard") for e in header.get("event_kinds", [])}


def label(data):
    for k in LABEL_KEYS:
        if isinstance(data.get(k), str) and data[k]:
            return data[k]
    return json.dumps(data, sort_keys=True)[:60]


def pct(xs, p):
    if not xs:
        return None
    xs = sorted(xs)
    return xs[max(0, -(-len(xs) * p // 100) - 1)]  # nearest rank


def median(xs):
    if not xs:
        return None
    xs = sorted(xs)
    n = len(xs)
    return xs[n // 2] if n % 2 else (xs[n // 2 - 1] + xs[n // 2]) / 2


def mean(xs):
    return sum(xs) / len(xs) if xs else None


def r3(x):
    return None if x is None else round(x, 3)


def uniformity(run, events=None):
    """Statistics of how decisive a policy was, from the decision events (and autoplay/config.json for N).
    buttons runs (decisions carry `held`): decisiveness max(p, 1-p) over decisions x buttons (median, mean), share of
    those within 0.45-0.55, distinct held sets, share of all-no decisions, per-button positive rate (applied set).
    combos runs: median top probability, top x N (N = enum size), distinct actions, share of no-button decisions."""
    if events is None:
        events = load(run)[1]
    dec = [e["data"] for e in events if e["kind"] == "decision"]
    valid = [d for d in dec if not d.get("invalid") and not d.get("error")]
    out = {"decisions": len(dec)}
    if any("held" in d for d in dec):
        out["space"] = "buttons"
        held = [tuple(d.get("held") or []) for d in dec]
        out["distinct_held_sets"] = len(set(held))
        out["all_no_share"] = r3(sum(1 for h in held if not h) / len(held)) if held else None
        buttons = sorted({b for d in dec for b in (d.get("hold") or d.get("probabilities") or {})})
        out["positive_rate"] = {b: r3(sum(1 for h in held if b in h) / len(held)) for b in buttons} if held else {}
        ps = [p for d in valid for p in (d.get("probabilities") or {}).values()]
        dec_ = [max(p, 1 - p) for p in ps]
        out["decisiveness_median"] = r3(median(dec_))
        out["decisiveness_mean"] = r3(mean(dec_))
        out["near_uniform_share"] = r3(sum(1 for p in ps if 0.45 <= p <= 0.55) / len(ps)) if ps else None
        out["noop_dominates"] = bool(held) and out["all_no_share"] >= 0.5
    else:
        out["space"] = "combos"
        segs = []
        try:
            segs = json.load(open(os.path.join(run, "autoplay", "config.json")))["segments"]
        except (OSError, ValueError, KeyError):
            pass
        n = len(segs[0].get("actions") or []) if segs else None
        tops = [max(d["probabilities"].values()) for d in valid if d.get("probabilities")]
        out["enum_size"] = n
        out["top_prob_median"] = r3(median(tops))
        out["top_prob_times_n_median"] = r3(median([t * n for t in tops])) if tops and n else None
        out["vectors"] = len(tops)
        acts = [d.get("action") for d in dec]
        out["distinct_actions"] = len(set(acts))
        nobtn = [not d.get("buttons") for d in dec]
        out["all_no_share"] = r3(sum(nobtn) / len(nobtn)) if nobtn else None
        out["noop_dominates"] = bool(nobtn) and out["all_no_share"] >= 0.5
    return out


def plan(run):
    header, events = load(run)
    end, hz = end_tick(run), header["tick_rate"]
    mid = end // 2
    std = std_map(header)
    # first outcome (success/fail), else first attempt, else the midpoint
    pick = None
    for want in (("success", "fail"), ("attempt",)):
        pick = next((e["tick"] for e in events if std.get(e["kind"]) in want), None)
        if pick is not None:
            break
    if pick is None:
        pick = mid
    a, b = max(0, pick - hz), min(end, pick + 4 * hz)
    if b <= a:
        a, b = max(0, end - 4 * hz), end
    frames = ""
    if (header.get("build", {}).get("renderer") or {}).get("frames"):
        frames = f"--frames-every {max(1, (b - a) // 4)}"
    print(mid, f"{a}-{b}", frames)


def progress_of(events, std):
    chal, scenes, last_scene, counts = {}, 0, None, {}
    for e in events:
        s = std.get(e["kind"])
        if s:
            counts[s] = counts.get(s, 0) + 1
        if s == "scene":
            scenes += 1
            last_scene = label(e["data"])
        if s in ("attempt", "success", "fail"):
            c = chal.setdefault(label(e["data"]) if s != "fail" or e["data"].get("challenge") else "(unattributed)", {"attempts": 0, "cleared": 0, "fails": 0})
            c[{"attempt": "attempts", "success": "cleared", "fail": "fails"}[s]] += 1
    return {"scenes_seen": scenes, "last_scene": last_scene, "standard_event_counts": counts, "challenges": chal}


def jsonl(path):
    if not os.path.exists(path):
        return []
    with open(path, encoding="utf-8") as f:
        return [json.loads(l) for l in f if l.strip()]


def iso_s(t):
    from datetime import datetime
    return datetime.fromisoformat(t.replace("Z", "+00:00")).timestamp()


def agent(run, envpath):
    """decisions = acts in wall.jsonl; latency = wall gap between consecutive acts; cost from agent.jsonl."""
    env = json.load(open(envpath))
    header, events = load(run)
    acts = [w for w in jsonl(os.path.join(run, "wall.jsonl")) if " act " in w.get("command", "") and not w["command"].rstrip().endswith(" quit")]
    ev = jsonl(os.path.join(run, "agent.jsonl"))
    calls = [e for e in ev if e["kind"] == "tool_call" and "playtrace" in (e.get("command") or "")]
    failed = sum(1 for c in calls if c.get("success") is False)
    gaps = [(iso_s(b["wall_start"]) - iso_s(a["wall_end"])) * 1000 for a, b in zip(acts, acts[1:])]
    span = iso_s(acts[-1]["wall_end"]) - iso_s(acts[0]["wall_start"]) if acts else 0
    costs = [e["cost_usd"] for e in ev if e["kind"] == "model_request" and isinstance(e.get("cost_usd"), (int, float))]
    judge = env["cost_judge_usd"]
    play = round(sum(costs), 6) if costs else None
    out = {
        "game": os.path.basename(env["game"]), "player": "claude-haiku-agent", "run": run, "fork": env.get("fork"), "bundle": env.get("bundle"),
        "end_tick": end_tick(run), "decisions": len(acts), "tool_calls": len(calls), "failed_tool_calls": failed,
        "valid_rate": round(len(acts) / (len(acts) + failed), 3) if acts else None,
        "wall_s": round(span, 1), "decisions_per_wall_s": round(len(acts) / span, 3) if span else None,
        "latency_source": "wall.jsonl: gap from one act's wall_end to the next act's wall_start (includes model thinking)",
        "latency_median_ms": median(gaps), "latency_p95_ms": pct(gaps, 95),
        "model_requests": len(costs), "agent_events": len(ev),
        "progress": progress_of(events, std_map(header)),
        "replay_ok": env["replay_rc"] == 0, "fork_replay_ok": env["fork_replay_rc"] == 0,
        "fork_rc": env["fork_rc"], "bundle_rc": env["bundle_rc"], "export_rc": env["export_rc"], "judge_rc": env["judge_rc"],
        "ingest_rc": env["ingest_rc"], "timeline_rc": env["timeline_rc"],
        "cost_play_usd": play, "cost_judge_usd": judge,
        "cost_usd": None if play is None or judge is None else round(play + judge, 6),
        "cost_note": "play cost = sum of model_request cost_usd in agent.jsonl",
    }
    print(json.dumps(out, separators=(",", ":")))


def metrics(run, envpath):
    env = json.load(open(envpath))
    header, events = load(run)
    std = std_map(header)
    dec = [e["data"] for e in events if e["kind"] == "decision"]
    invalid = sum(1 for d in dec if d.get("invalid") or "invalid_raw" in d)
    errors = sum(1 for d in dec if d.get("error"))
    lat = [d["latency_ms"] for d in dec if isinstance(d.get("latency_ms"), (int, float))]
    goals = [e["data"] for e in events if e["kind"] == "goal"]
    glat = [g["latency_ms"] for g in goals if isinstance(g.get("latency_ms"), (int, float))]
    wall = None
    m = re.search(r"wall time ([\d.]+) s", env.get("autoplay_log", ""))
    if m:
        wall = float(m.group(1))
    progress = progress_of(events, std)
    play_cost = env.get("cost_play_usd")
    judge_cost = env.get("cost_judge_usd")
    out = {
        "game": os.path.basename(env["game"]), "player": env["player"], "policy": env["policy"], "planner": env.get("planner") or None,
        "run": run, "fork": env.get("fork"), "bundle": env.get("bundle"), "end_tick": end_tick(run),
        "decisions": len(dec), "invalid": invalid, "policy_errors": errors,
        "valid_rate": round((len(dec) - invalid - errors) / len(dec), 3) if dec else None,
        "wall_s": wall, "decisions_per_wall_s": round(len(dec) / wall, 3) if wall and dec else None,
        "latency_source": "decision events data.latency_ms (policy call, game frozen)",
        "latency_median_ms": median(lat), "latency_p95_ms": pct(lat, 95),
        "planner_calls": len(goals), "planner_errors": sum(1 for g in goals if g.get("error")),
        "planner_latency_median_ms": median(glat),
        "progress": progress, "uniformity": uniformity(run, events),
        "replay_ok": env["replay_rc"] == 0, "fork_replay_ok": env["fork_replay_rc"] == 0,
        "fork_rc": env["fork_rc"], "bundle_rc": env["bundle_rc"], "export_rc": env["export_rc"], "judge_rc": env["judge_rc"],
        "autoplay_rc": env["autoplay_rc"],
        "cost_play_usd": play_cost, "cost_judge_usd": judge_cost,
        "cost_usd": None if play_cost is None or judge_cost is None else round(play_cost + judge_cost, 6),
        "cost_note": env.get("cost_note"),
    }
    print(json.dumps(out, separators=(",", ":")))


if __name__ == "__main__":
    if sys.argv[1] == "plan":
        plan(sys.argv[2])
    elif sys.argv[1] == "uniformity":
        print(json.dumps(uniformity(sys.argv[2]), separators=(",", ":")))
    elif sys.argv[1] == "agent":
        agent(sys.argv[2], sys.argv[3])
    elif sys.argv[1] == "metrics":
        metrics(sys.argv[2], sys.argv[3])
    else:
        sys.exit(__doc__)
