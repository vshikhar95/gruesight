#!/usr/bin/env python3
"""Stage C per-cycle metrics from a run dir (stdlib only).   usage: metrics.py <run-dir> [base-tick (NX 968, Mari0 0) | --base=parent] [--ledge-y 50]
  --base=parent  base tick = the header's parent.tick (a forked session), so attempts, deaths and acts exclude the inherited prefix

Definitions (from the Stage C report, 2026-11-25):
  attempts      takeoffs with cause jump after the base tick
  ledge reached first `land` in Start Point with centre y < 5.0 tiles (y in tenths < 50): standing at tile row <= 4, the slope
                stairway to the door (the base is Quote on the floor at row 8). attempts_to_ledge counts jump takeoffs up to and
                including that flight; censored (None) if it never happens.
  hold          frames the jump button is held from the press that began the flight to the release (cap: landing)
  window        the first N=10 tool calls that advanced the game ("decisions")

Mari0 1-1 (base tick 0; header game "mari0-ae"; map mappacks/smb/1-1.txt, 15 rows, ground top at row 13, y of a standing centre 12.6):
  target        the FIRST pipe, columns 28-29 (x 28.0-30.0 tiles), 2 tiles tall: Mario's centre must rise more than 2.0 tiles to land on it.
                A tap rises 1.8 (walking) / 2.0 (running) and stops short; a 4-frame hold rises 2.5 and clears it (verified by scripted runs,
                see the report). target_reached = first `land` with x >= 30.0 tiles (a land on the pipe top, x 28-30, is not past it; the
                walk-off after it is). attempts_to_target counts jump takeoffs up to and including that flight, decisions_to_target the acting
                calls started up to its land tick; censored (None) if never. Stomp bounces held with jump count as takeoffs (cause jump).
  progress_x    max over flight events (takeoff/apex/land x, tenths -> tiles) and the final `look` (cycle2.sh, 198 - "Flagpole: N right",
                +-1 tile); events only see where Mario jumped or landed, so a pure walker is covered by the final look only.
  pipes_cleared 0-4: pipes 1-4 (right edges 30, 40, 48, 59; heights 2, 3, 4, 4) with a land at or past the right edge.
  notes_cmds    `note` commands the player ran (the XN arm).
  --target pipe3 (notes retest, 2026-11-27): target = pipe 3 (cols 46-47, 4 tall, right edge 48). Standing and tap jumps fail; a walking
                jump clears it with >= ~1.8 tiles of run-up and a hold >= 20 frames (scripted grid, scratchpad target-probe). It needs
                speed plus a held jump, NOT the run button. target_reached = first `land` past it on the ground: x >= 47.5 and y >= 11.5
                tiles (a land on its top is y ~8.6), or any land at x >= 49.0. pipe3_attempts = jump takeoffs with 40.0 <= x < 48.0 up to
                and including the target flight (all of them if censored); ticks_to_target = its land tick minus the base tick.

Level-ordered progress (Mari0; relay design B), over the WHOLE trace, not after the base: game over resets to 1-1 but the furthest ever counts.
  scene events (data.place "WORLD w-l" or "WORLD w-l SUBLEVEL n", sublevel 0 when absent) open a level span that lasts to the next scene.
  progress_level       furthest (world, level, sublevel) ever reached, as "w-l/n" (e.g. "1-2/1"); a bonus sublevel outranks its main level
  progress_x_in_level  max x (tiles) of takeoff/apex/land events inside that level's spans, plus the final look's Flagpole position when the run
                       ends in that level and it is 1-1 (the 198 flagpole column is 1-1's only)
  progress_rank        world*1e6 + level*1e4 + sublevel*1e3 + progress_x_in_level (x < 1000 tiles): sortable, higher is further
  game_overs           `retry` events with reason "game over" after the base tick
  deaths_by_level      {"w-l/n": [x tiles of the latest flight event in that level before each `fail` after the base tick, None if none yet]}
"""
import json, re, sys, os, statistics
from datetime import datetime
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "stage_c"))   # cycle_status.py is current code
import cycle_status

def jl(p):
    try: return [json.loads(l) for l in open(p) if l.strip()]
    except FileNotFoundError: return []

def ms(ts): return datetime.fromisoformat(ts).timestamp() * 1000

def attribute_acts(calls, wall, tol=2000):
    """agent-ingest joins an act to the tool call whose window (+-250 ms) contains it; an act that misses by clock jitter has no call.
    Give each such act to the nearest act-less playtrace `act` call within `tol` ms (in place); return how many stay unattributed."""
    have = {a for c in calls for a in c.get("acts") or []}
    free = [c for c in calls if not c.get("acts") and re.search(r"\bact\b", c.get("command") or "")]
    left = 0
    for w in sorted((w for w in wall if w["tick"] not in have), key=lambda w: w["wall_start"]):
        near = [c for c in free if abs(ms(c["t_wall"]) - ms(w["wall_start"])) <= tol]
        if not near: left += 1; continue
        c = min(near, key=lambda c: abs(ms(c["t_wall"]) - ms(w["wall_start"]))); c["acts"] = [w["tick"]]; free.remove(c)
    return left

SCENE = re.compile(r"WORLD (\d+)-(\d+)(?: SUBLEVEL (\d+))?")
def lvl_key(place):
    m = SCENE.search(place or "")
    return (int(m.group(1)), int(m.group(2)), int(m.group(3) or 0)) if m else None
def lvl_name(k): return "%d-%d/%d" % k

def level_progress(ev, end, look_n=None, base=0):
    """see the module docstring; ev = the trace's events in order; look_n = N of the final look's "Flagpole: N right" or None."""
    scenes = [(e["tick"], lvl_key(e["data"].get("place"))) for e in ev if e["kind"] == "scene"]
    scenes = [(t, k) for t, k in scenes if k]
    if not scenes or scenes[0][0] > 0: scenes.insert(0, (0, (1, 1, 0)))  # a run starts in 1-1 unless a scene says otherwise
    spans = [(t, scenes[i + 1][0] if i + 1 < len(scenes) else end + 1, k) for i, (t, k) in enumerate(scenes)]
    def span_of(t): return next((s for s in reversed(spans) if s[0] <= t), spans[0])
    far = max(k for _, _, k in spans)
    fl = [(e["tick"], e["data"]["x"] / 10) for e in ev if e["kind"] in ("takeoff", "apex", "land")]
    xs = [x for t, x in fl if span_of(t)[2] == far]
    if look_n is not None and spans[-1][2] == far == (1, 1, 0): xs.append(198.0 - look_n)
    x = round(max(xs), 1) if xs else 0.0
    dbl = {}
    for e in ev:
        if e["kind"] == "fail" and e["tick"] > base:
            t0, _, k = span_of(e["tick"])
            prev = [fx for t, fx in fl if t0 <= t <= e["tick"]]
            dbl.setdefault(lvl_name(k), []).append(prev[-1] if prev else None)
    return {"progress_level": lvl_name(far), "progress_x_in_level": x, "progress_rank": far[0] * 1e6 + far[1] * 1e4 + far[2] * 1e3 + x,
            "game_overs": sum(1 for e in ev if e["kind"] == "retry" and e["tick"] > base and e["data"].get("reason") == "game over"), "deaths_by_level": dbl}

M0_PIPES = [(30, 2), (40, 3), (48, 4), (59, 4)]  # (right edge in tiles, height); first = the learnability target
def main(run, base=None, ledge_y=50, N=10, target="pipe1", player="haiku"):
    tr = jl(run + "/trace.jsonl"); inputs = jl(run + "/inputs.jsonl")
    m0 = bool(tr) and "mari0" in str(tr[0].get("game", ""))
    if base == "parent": base = ((tr[0].get("parent") or {}).get("tick") or 0) if tr else 0
    if base is None: base = 0 if m0 else 968
    assert tr and inputs, "empty trace or inputs"
    ev = [e for e in tr if e.get("type") == "event"]
    end = sum(r["frames"] for r in inputs)
    assert end >= base, f"run shorter than base ({end} < {base})"
    assert max((e["tick"] for e in ev), default=0) <= end, "trace has events past the end of inputs.jsonl (truncated inputs?)"
    for k in ("takeoff", "land"):
        ids = [e["data"]["flight"] for e in ev if e["kind"] == k]
        assert len(ids) == len(set(ids)), f"duplicate {k} flight ids (flight counter reset?)"
    held = [None]  # held[i] = buttons during the frame ending at tick i
    for r in inputs: held += [set(r["buttons"])] * r["frames"]
    stages = [(e["tick"], e["data"]["place"]) for e in ev if e["kind"] == ("scene" if m0 else "stage_enter")]
    def stage_at(t):
        s = None
        for tick, p in stages:
            if tick <= t: s = p
        return s
    to = {e["data"]["flight"]: e for e in ev if e["kind"] == "takeoff" and e["tick"] > base}
    land = {e["data"]["flight"]: e for e in ev if e["kind"] == "land" and e["data"]["flight"] in to}
    jumps = []
    for fl in sorted(to):
        t = to[fl]; d = t["data"]
        if d.get("cause") != "jump": continue
        i = t["tick"] if t["tick"] < len(held) and "jump" in held[t["tick"]] else t["tick"] - 1
        if i < 1 or "jump" not in held[i]: hold = None
        else:
            p = i
            while p - 1 >= 1 and "jump" in held[p - 1]: p -= 1
            r = i
            cap = land[fl]["tick"] if fl in land else end  # no land (death, bounce, pipe): the whole press counts
            while r + 1 <= min(cap, end) and "jump" in held[r + 1]: r += 1
            hold = r - p + 1
        ap = next((e for e in ev if e["kind"] == "apex" and e["data"]["flight"] == fl), None)
        rose = (d["y"] - ap["data"]["y"]) if ap else 0
        run_b = bool(i >= 1 and i < len(held) and held[i] and "run" in held[i])
        jumps.append({"flight": fl, "tick": t["tick"], "hold": hold, "rose": rose, "x": d["x"], "y": d["y"], "run": run_b,
                      "land": (land[fl]["data"]["x"], land[fl]["data"]["y"], land[fl]["tick"]) if fl in land else None})
    # ledge: first land in Start Point above row 5
    ledge_fl = next((fl for fl in sorted(land) if stage_at(land[fl]["tick"]) == "Start Point" and land[fl]["data"]["y"] < ledge_y), None)
    attempts_ledge = sum(1 for j in jumps if ledge_fl is not None and j["flight"] <= ledge_fl) if ledge_fl is not None else None
    # Mari0 target: first land at or past the first pipe's right edge
    px = lambda e: e["data"]["x"] / 10
    if m0 and target == "pipe3":
        past3 = lambda e: (px(e) >= 47.5 and e["data"]["y"] >= 115) or px(e) >= 49.0
        t_fl = next((fl for fl in sorted(land) if past3(land[fl])), None)
    else:
        t_fl = next((fl for fl in sorted(land) if px(land[fl]) >= M0_PIPES[0][0]), None) if m0 else ledge_fl
    pipe3_attempts = sum(1 for j in jumps if 400 <= j["x"] < 480 and (t_fl is None or j["flight"] <= t_fl)) if m0 else None
    t_tick = land[t_fl]["tick"] if t_fl is not None else None
    attempts_t = sum(1 for j in jumps if j["flight"] <= t_fl) if t_fl is not None else None
    cleared = sum(1 for edge, _ in M0_PIPES if any(px(l) >= edge for l in land.values())) if m0 else None
    xs = [px(e) for e in ev if e["kind"] in ("takeoff", "apex", "land") and e["tick"] > base]
    look_n = None
    try:
        look_n = int(re.search(r"Flagpole: (\d+) right", open(run + "/cycle/final-look.txt").read()).group(1)); xs.append(198.0 - look_n)
    except (OSError, AttributeError): pass
    progress_x = round(max(xs), 1) if xs else None
    cave = next((t for t, p in stages if p == "First Cave" and t > base), None)
    attempts_cave = sum(1 for j in jumps if cave is not None and j["tick"] <= cave) if cave is not None else None
    ys = [e["data"]["y"] for e in ev if e["kind"] in ("land", "apex") and e["tick"] > base and stage_at(e["tick"]) == "Start Point"]
    # decisions, commands, tokens from agent.jsonl
    ag = jl(run + "/agent.jsonl"); wall = jl(run + "/wall.jsonl")
    calls = [e for e in ag if e["kind"] == "tool_call" and "playtrace" in (e.get("command") or "")]
    mreq = [e for e in ag if e["kind"] == "model_request"]
    unmatched = attribute_acts(calls, wall)
    acting = [c for c in calls if c.get("acts")]
    segs = []  # one entry per ';'-separated command piece (a call may chain several `playtrace act`), text after `act <dir>` when present
    for c in calls:
        for piece in (c["command"] or "").replace('"', "").replace("'", "").split(";"):
            m = re.search(r"\bact\s+\S+\s+(.*)$", piece)
            segs.append((m.group(1) if m else piece).strip())
    verbs = {}
    for sg in segs:
        w = sg.split()
        if w: verbs[w[0]] = verbs.get(w[0], 0) + 1
    flat = " ".join(segs)
    contam = [k for k in ("--facts", "--told", " new ", "fork", "--notes", "note ") if k in " " + flat + " " or k in flat]
    if re.search(r"playtrace\S*\s+notes\b", flat): contam.append("notes-cmd")
    notes_cmds = sum(1 for sg in segs if sg.split()[:1] == ["note"] or re.match(r"^\S*playtrace\S* note\b", sg))
    failed = sum(1 for c in calls if c.get("success") is False)
    frames_at = {w["tick"]: w["frames"] for w in wall}
    assert not acting or wall, "agent.jsonl has acting calls but wall.jsonl is missing or empty"
    win_end = max((a + frames_at.get(a, 0) for c in acting[:N] for a in c["acts"]), default=base)
    t_dec = sum(1 for c in acting if t_tick is not None and min(c["acts"]) <= t_tick) if t_tick is not None else None
    wj = [j for j in jumps if j["tick"] <= win_end and j["hold"] is not None]
    buckets = sorted({j["hold"] // 4 for j in wj})
    holds = [j["hold"] for j in jumps if j["hold"] is not None]
    first_land = min((land[f]["tick"] for f in land), default=None)
    before = [j["hold"] for j in jumps if j["hold"] is not None and first_land is not None and j["tick"] <= first_land]
    after = [j["hold"] for j in jumps if j["hold"] is not None and first_land is not None and j["tick"] > first_land]
    new_bucket_after = bool(after) and any(h // 4 not in {b // 4 for b in before} for h in after)
    cmd_holds = []
    for sg in segs:
        w = sg.split()
        if len(w) >= 2 and w[0] == "step" and "jump" in w[2:] and w[1].isdigit(): cmd_holds.append(int(w[1]))
        elif len(w) >= 3 and w[0] == "hold" and "jump" in w[1:-1] and w[-1].isdigit(): cmd_holds.append(int(w[-1]))   # current grammar; the step/press lines are for runs recorded before it
        elif w[:2] == ["press", "jump"] or w[:2] == ["tap", "jump"]: cmd_holds.append(1)
    share = lambda f: round(sum(1 for h in holds if f(h)) / len(holds), 3) if holds else None
    tin = sum((m.get("input_tokens") or 0) + (m.get("cache_read_tokens") or 0) + (m.get("cache_creation_tokens") or 0) for m in mreq)
    cost = sum(m.get("cost_usd") or 0 for m in mreq)
    models = cycle_status.models_of(run)
    status = cycle_status.status_of(models, player)
    try: replay_log = open(run + "/cycle/replay.log").read()
    except OSError: replay_log = None   # runs before the cycle scripts wrote it: no opinion
    if status == "ok" and replay_log is not None and not re.search(r"^ok: replayed ", replay_log, re.M): status = "INVALID_replay"
    if status == "ok" and not mreq: status = "no_agent_log"   # agent.jsonl missing or without model requests: decisions, tokens and cost would read as 0
    res = {
        "run": run, "status": status, "models": models, "game": "mari0" if m0 else "nx", "target_reached": t_fl is not None, "attempts_to_target": attempts_t,
        "decisions_to_target": t_dec, "target": target if m0 else "ledge", "pipe3_attempts": pipe3_attempts,
        "ticks_to_target": (t_tick - base) if t_tick is not None else None, "progress_x": progress_x, "pipes_cleared": cleared, "notes_cmds": notes_cmds,
        "share_hold_le3": share(lambda h: h <= 3), "share_hold_ge20": share(lambda h: h >= 20), "end_tick": end, "acts_ticks": end - base, "decisions": len(acting), "tool_calls": len(calls),
        "scenes": [p for t, p in stages if t > base] or ["Start Point"], "first_cave_tick": cave, "ledge_reached": ledge_fl is not None,
        "ledge_tick": land[ledge_fl]["tick"] if ledge_fl is not None else None,
        "min_land_apex_y_start_point": min(ys) if ys else None,
        "n_jumps": len(jumps), "attempts_to_ledge": attempts_ledge, "attempts_to_cave": attempts_cave,
        "holds": holds, "max_hold": max(holds) if holds else None, "rose_max": max((j["rose"] for j in jumps), default=None),
        "share_hold_le10": share(lambda h: h <= 10), "share_hold_ge16": share(lambda h: h >= 16), "share_hold_ge34": share(lambda h: h >= 34),
        "explore_buckets_first10": buckets, "explore_ge2": len(buckets) >= 2, "window_jumps": len(wj),
        "hold_before_first_land": before, "hold_after_first_land": after, "new_hold_bucket_after_experience": new_bucket_after,
        "cmd_holds": cmd_holds, "jumps": jumps, "deaths": [e["tick"] for e in ev if e["kind"] in ("fail", "death") and e["tick"] > base], "acts_unattributed": unmatched, "verbs": verbs, "contaminated": contam,
        "failed_tool_calls": failed, "invalid_rate": round(failed / len(calls), 3) if calls else None,
        "model_requests": len(mreq), "input_tokens_total": tin, "tokens_per_observation": round(tin / len(calls)) if calls and mreq else None,
        "output_tokens": sum(m.get("output_tokens") or 0 for m in mreq), "cost": round(cost, 4) if mreq else None,
    }
    if m0: res.update(level_progress(ev, end, look_n, base))
    if not ag:  # no agent.jsonl (scripted run, or ingest never ran): these are unknown, not 0
        for k in ("decisions", "tool_calls", "model_requests", "input_tokens_total", "output_tokens", "cost", "failed_tool_calls"): res[k] = None
    return res

if __name__ == "__main__":
    a = [x for x in sys.argv[1:] if not x.startswith("--")]
    if "--base=parent" in sys.argv[1:]: a[1:2] = ["parent"]
    tg = next((x.split("=", 1)[1] for x in sys.argv[1:] if x.startswith("--target=")), "pipe1")
    pl = next((x.split("=", 1)[1] for x in sys.argv[1:] if x.startswith("--player=")), "haiku")
    print(json.dumps(main(a[0], (a[1] if a[1] == "parent" else int(a[1])) if len(a) > 1 else None, target=tg, player=pl)))
