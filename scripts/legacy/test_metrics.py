#!/usr/bin/env python3
"""Ground-truth tests for metrics.py / analyze.py / block_a.py on synthetic runs; every expected value is worked out by hand in the comment.
run: python3 -I scripts/legacy/test_metrics.py"""
import json, os, sys, tempfile
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "..", "stage_c"))   # analyze.py is current code
import metrics, analyze, block_a
jl = metrics.jl

def ev(tick, kind, **data): return {"type": "event", "tick": tick, "kind": kind, "data": data}
def wr(p, rows): open(p, "w").write("".join(json.dumps(r) + "\n" for r in rows))
def mk(events, inputs, game="mari0-ae", agent=None, wall=None, claude=None, look=None):
    d = tempfile.mkdtemp(); wr(d + "/trace.jsonl", [{"type": "header", "game": game}] + events); wr(d + "/inputs.jsonl", inputs)
    if agent is not None: wr(d + "/agent.jsonl", agent)
    if wall is not None: wr(d + "/wall.jsonl", wall)
    os.makedirs(d + "/cycle")
    if claude is not None: json.dump(claude, open(d + "/cycle/claude.json", "w"))
    if look is not None: open(d + "/cycle/final-look.txt", "w").write(look)
    return d
def rec(frames, *b): return {"buttons": list(b), "frames": frames}
def jump(fl, t, x=100, y=126, cause="jump"): return ev(t, "takeoff", cause=cause, flight=fl, x=x, y=y)
def land(fl, t, x, y=126): return ev(t, "land", flight=fl, x=x, y=y)
def holds(inputs, events, **kw): return [j["hold"] for j in metrics.main(mk(events, inputs), 0, **kw)["jumps"]]
def raises(f):
    try: f()
    except AssertionError: return True
    return False

# --- hold: frames idx 1-30 right, 31-50 jump (two records of 10), 51-70 right. takeoff tick 31 = first jump frame.
IN = [rec(30, "right"), rec(10, "right", "jump"), rec(10, "right", "jump"), rec(20, "right")]
def test_hold_two_records():  # press 31..50 = 20 frames though it spans two input records; run flag False; rose = 126-90
    m = metrics.main(mk([jump(1, 31), ev(40, "apex", flight=1, x=120, y=90), land(1, 60, 150)], IN), 0)
    assert [j["hold"] for j in m["jumps"]] == [20] and m["jumps"][0]["rose"] == 36 and m["jumps"][0]["run"] is False and m["max_hold"] == 20
def test_hold_cap_landing():  # landing at 40 cuts the 20-frame press to 31..40 = 10
    assert holds(IN, [jump(1, 31), land(1, 40, 150)]) == [10]
def test_hold_tick1():  # press at the very first frame: idx 1..5 = 5
    assert holds([rec(5, "jump"), rec(10)], [jump(1, 1), land(1, 8, 120)]) == [5]
def test_hold_one_frame_late_event():  # takeoff stamped a frame after the 1-frame tap (31): fallback to tick-1 -> hold 1
    assert holds([rec(30), rec(1, "jump"), rec(20)], [jump(1, 32), land(1, 40, 120)]) == [1]
def test_hold_press_before_takeoff():  # press began at 21 (stomp bounce held), takeoff 31, no land: idx 21..35 = 15 (documented: whole press)
    assert holds([rec(20), rec(15, "jump"), rec(5)], [jump(1, 31)]) == [15]
def test_hold_death_no_land():  # died at 33, button still held to 50: no land -> whole press 20 (design: the command's length)
    assert holds(IN, [jump(1, 31), ev(33, "fail", reason="enemy")]) == [20]
def test_hold_none():  # takeoff with no jump button held anywhere near: hold None, still counted as a jump attempt
    m = metrics.main(mk([jump(1, 31), land(1, 40, 150)], [rec(60, "right")]), 0)
    assert m["jumps"][0]["hold"] is None and m["n_jumps"] == 1 and m["max_hold"] is None and m["share_hold_le3"] is None
def test_run_flag():
    assert metrics.main(mk([jump(1, 31), land(1, 60, 150)], [rec(30), rec(20, "run", "jump"), rec(20)]), 0)["jumps"][0]["run"] is True
def test_fall_not_a_jump():
    m = metrics.main(mk([jump(1, 31, cause="fall"), land(1, 40, 150)], [rec(60)]), 0)
    assert m["n_jumps"] == 0 and m["holds"] == []

# --- deaths = every fail (Mari0) / death (NX) event after the base, including a final death with no retry
def test_deaths():
    m = metrics.main(mk([ev(100, "fail", reason="pit"), ev(150, "retry", reason="pit"), ev(300, "fail", reason="enemy"), ev(400, "run_end")], [rec(400)]), 0)
    assert m["deaths"] == [100, 300]
    m = metrics.main(mk([ev(120, "death", reason="hp"), ev(130, "stage_enter", place="Start Point")], [rec(200)], game="nx"), 100)
    assert m["deaths"] == [120]

# --- Mari0 first pipe: first land at x >= 30.0 tiles. Flights 1 jump, 2 fall, 3 jump (lands on pipe top 29.5), 4 jump (lands 30.5)
def test_pipe1_target():
    E = [jump(1, 10), land(1, 20, 100), jump(2, 30, cause="fall"), land(2, 35, 150), jump(3, 40), land(3, 50, 295), jump(4, 60), land(4, 90, 305), jump(5, 100), land(5, 110, 400)]
    m = metrics.main(mk(E, [rec(300, "right")]), 0)
    assert m["target_reached"] and m["attempts_to_target"] == 3 and m["ticks_to_target"] == 90  # jumps 1,3,4 (the fall is not an attempt)
    m = metrics.main(mk(E[:6], [rec(300, "right")]), 0)  # lands up to 29.5 only: censored, never 0
    assert not m["target_reached"] and m["attempts_to_target"] is None and m["ticks_to_target"] is None
def test_pipes_cleared():  # right edges 30, 40, 48, 59: a land at 40.0 clears 1 and 2; 29.9 clears none
    c = lambda xs: metrics.main(mk([e for i, x in enumerate(xs) for e in (jump(i + 1, 10 + 10 * i), land(i + 1, 15 + 10 * i, x))], [rec(300)]), 0)["pipes_cleared"]
    assert c([299]) == 0 and c([299, 400]) == 2 and c([480]) == 3 and c([590]) == 4
def test_progress_x():  # max over takeoff/apex/land x (tenths) and the final look (198 - 50 = 148)
    E = [jump(1, 10, x=100), ev(15, "apex", flight=1, x=1255, y=90), land(1, 20, 1100)]
    assert metrics.main(mk(E, [rec(60)]), 0)["progress_x"] == 125.5
    assert metrics.main(mk(E, [rec(60)], look="Flagpole: 50 right"), 0)["progress_x"] == 148.0

# --- pipe 3 target: land past it on the ground (x >= 47.5 and y >= 11.5) or any land at x >= 49.0; attempts = takeoffs 40.0 <= x < 48.0
def test_pipe3():
    E = [jump(1, 10, x=410), land(1, 20, 476, 86),  # on its top (y 8.6): not past
         jump(2, 30, x=479), land(2, 40, 476, 126),  # takeoff 47.9 counts (< 48.0); ground land at 47.6: past -> target flight 2
         jump(3, 50, x=420), land(3, 60, 500), jump(4, 70, x=480)]  # after the target: not counted; x = 48.0 outside the zone anyway
    m = metrics.main(mk(E, [rec(300)]), 0, target="pipe3")
    assert m["target_reached"] and m["pipe3_attempts"] == 2 and m["ticks_to_target"] == 40 and m["target"] == "pipe3"
    m = metrics.main(mk([jump(1, 10, x=410), land(1, 20, 490, 86)], [rec(300)]), 0, target="pipe3")  # any land at x >= 49.0
    assert m["target_reached"]
    m = metrics.main(mk([jump(1, 10, x=410), land(1, 20, 476, 86), jump(2, 30, x=399), land(2, 40, 440)], [rec(300)]), 0, target="pipe3")
    assert not m["target_reached"] and m["pipe3_attempts"] == 1 and m["ticks_to_target"] is None  # censored; x 39.9 is outside the zone

# --- --base=parent: session 2 forked at tick 100 of a 2-session chain; the inherited prefix (jump 1, death at 60) is not its own
def test_base_parent():
    d = mk([jump(1, 30), land(1, 40, 150), ev(60, "fail", reason="pit"), jump(2, 130), land(2, 140, 200), ev(180, "fail", reason="enemy"), ev(190, "fail", reason="pit")], [rec(200)])
    tr = jl(d + "/trace.jsonl"); tr[0]["parent"] = {"run": "root", "tick": 100}; wr(d + "/trace.jsonl", tr)
    whole, own = metrics.main(d, 0), metrics.main(d, "parent")
    assert whole["n_jumps"] == 2 and whole["deaths"] == [60, 180, 190]
    assert own["n_jumps"] == 1 and own["deaths"] == [180, 190] and own["acts_ticks"] == 100
    assert metrics.main(mk([jump(1, 30), land(1, 40, 150)], [rec(60)]), "parent")["acts_ticks"] == 60  # no parent: base 0

# --- level-ordered progress. 1-1 (flights x 100, 250) -> pipe to 1-2 sublevel 1 (x 30) back to 1-2 (x 120, 80.0 later? no: 12.0) -> game over -> 1-1 again.
def scene(t, place): return ev(t, "scene", place=place)
def test_level_progress():
    E = [scene(0, "WORLD 1-1"), jump(1, 10, x=100), land(1, 20, 2500),
         scene(100, "WORLD 1-2"), jump(2, 110, x=50), land(2, 120, 1200), ev(125, "fail", reason="enemy"),
         scene(130, "WORLD 1-2"), jump(3, 140, x=900), land(3, 150, 1000), scene(200, "WORLD 1-2 SUBLEVEL 1"), jump(4, 210, x=300), land(4, 220, 300),
         scene(300, "WORLD 1-1"), jump(5, 310, x=5000), land(5, 320, 5500), ev(330, "fail", reason="pit"), ev(335, "retry", reason="game over"), ev(340, "fail", reason="x")]
    m = metrics.main(mk(E, [rec(400)]), 0)
    # furthest = 1-2/1 (sublevel outranks main), its x = 30.0 (max of takeoff 30.0, land 30.0); the 1-1 x 550 is ignored
    assert m["progress_level"] == "1-2/1" and m["progress_x_in_level"] == 30.0 and m["progress_rank"] == 1 * 1e6 + 2 * 1e4 + 1 * 1e3 + 30.0
    assert m["game_overs"] == 1
    # deaths: 125 in 1-2 after the flight land at 120 (x 120.0); 330 in 1-1 after land at 320 (550.0); 340: the latest flight in that span is still 550.0
    assert m["deaths_by_level"] == {"1-2/0": [120.0], "1-1/0": [550.0, 550.0]}
    # a later level always outranks any x in an earlier one; no scene = 1-1; the final look counts only in the furthest, final 1-1
    a = metrics.main(mk([jump(1, 10, x=100), land(1, 20, 500)], [rec(50)], look="Flagpole: 50 right"), 0)
    assert a["progress_level"] == "1-1/0" and a["progress_x_in_level"] == 148.0 and a["progress_rank"] == 1e6 + 1e4 + 148.0 and a["deaths_by_level"] == {}
    b = metrics.main(mk([scene(5, "WORLD 1-2"), jump(1, 10, x=100), land(1, 20, 105)], [rec(50)], look="Flagpole: 50 right"), 0)
    assert b["progress_level"] == "1-2/0" and b["progress_x_in_level"] == 10.5 and b["progress_rank"] > a["progress_rank"]
    c = metrics.main(mk([scene(0, "WORLD 2-1"), jump(1, 10, x=100)], [rec(50)]), 0)
    assert c["progress_level"] == "2-1/0" and c["progress_rank"] == 2e6 + 1e4 + 10.0

# --- NX ledge: first land in Start Point with y < 50 (strict) after the base tick
def test_nx_ledge():
    E = [ev(0, "stage_enter", place="Start Point"), ev(150, "stage_enter", place="Shelter"),
         jump(1, 105), land(1, 120, 400, 62), jump(2, 125, cause="fall"), land(2, 128, 400, 50), jump(3, 130), land(3, 140, 400, 49),
         jump(4, 155), land(4, 160, 400, 30)]
    m = metrics.main(mk(E, [rec(300)], game="nx"), 100)
    assert m["ledge_reached"] and m["ledge_tick"] == 140 and m["attempts_to_ledge"] == 2 and m["target_reached"]  # jumps 1 and 3 (2 is a fall); y == 50 is not a ledge
    m = metrics.main(mk([ev(0, "stage_enter", place="Start Point"), ev(150, "stage_enter", place="Shelter"), jump(1, 155), land(1, 160, 400, 30)], [rec(300)], game="nx"), 100)
    assert not m["ledge_reached"] and m["attempts_to_ledge"] is None  # land at y 3.0 but in Shelter

# --- agent.jsonl: decisions, verbs, chained commands, notes, tokens, cost, invalid_rate, status
P = "/x/playtrace act /run "
def call(cmd, t="2026-11-25T12:00:00.000Z", ok=True, acts=None, tool="Bash"):
    r = {"kind": "tool_call", "tool_name": tool, "command": cmd, "success": ok, "t_wall": t}
    if acts is not None: r["acts"] = acts
    return r
def req(i, cr, cc, o, cost): return {"kind": "model_request", "input_tokens": i, "cache_read_tokens": cr, "cache_creation_tokens": cc, "output_tokens": o, "cost_usd": cost}
def wl(tick, frames, start="2026-11-25T12:00:00.000Z"): return {"tick": tick, "frames": frames, "wall_start": start, "wall_end": start}
def test_agent_numbers():
    A = [call(P + "step 20 right jump", acts=[0]),
         call(P + '"step 5 jump" ; /x/playtrace act /run step 3 right', acts=[20, 25]),
         call(P + "look", ok=False),
         call("/x/playtrace note RUN 1-1: walls; high", ok=True),
         call("cat foo"),  # not a playtrace call: ignored everywhere
         req(10, 100, 5, 7, 0.5), req(1, 2, 3, 3, 0.25)]
    W = [wl(0, 20), wl(20, 5), wl(25, 3)]
    cl = {"modelUsage": {"claude-haiku-5-5": {}}}
    m = metrics.main(mk([ev(28, "run_end")], [rec(20, "right", "jump"), rec(5, "jump"), rec(3, "right")], agent=A, wall=W, claude=cl), 0)
    assert m["tool_calls"] == 4 and m["decisions"] == 2 and m["failed_tool_calls"] == 1 and m["invalid_rate"] == 0.25
    assert m["verbs"] == {"step": 3, "look": 1, "high": 1, "/x/playtrace": 1} or m["verbs"] == {"step": 3, "look": 1, "/x/playtrace": 1, "high": 1}
    assert m["cmd_holds"] == [20, 5]  # the second `playtrace act` inside the chain is parsed too
    assert m["notes_cmds"] == 1 and "note " in m["contaminated"]
    assert m["input_tokens_total"] == 121 and m["output_tokens"] == 10 and m["cost"] == 0.75 and m["tokens_per_observation"] == 30 and m["model_requests"] == 2
    assert m["status"] == "ok" and m["models"] == ["claude-haiku-5-5"]
def test_status():
    run = lambda cl: metrics.main(mk([ev(5, "run_end")], [rec(5)], claude=cl), 0)["status"]
    assert run({"modelUsage": {"claude-haiku-5-5": {}, "claude-fable-5-2": {}}}) == "INVALID_model"
    assert run(None) == "unknown_model" and run({"modelUsage": {}}) == "unknown_model"
def test_unattributed_acts():  # an act that missed its call window by jitter goes to the nearest act-less `act` call within 2 s
    A = [call(P + "step 4 right", t="2026-11-25T12:00:00.000Z"), call(P + "step 4 right", t="2026-11-25T12:00:10.000Z", acts=[0])]
    W = [wl(0, 4, "2026-11-25T12:00:10.100Z"), wl(4, 4, "2026-11-25T12:00:00.260Z"), wl(8, 4, "2026-11-25T14:00:00.000Z")]
    m = metrics.main(mk([ev(12, "run_end")], [rec(12, "right")], agent=A, wall=W), 0)
    assert m["decisions"] == 2 and m["acts_unattributed"] == 1
def test_decisions_to_target():  # acting calls started at or before the target land tick (90): acts at 0, 60 count; 100 does not
    E = [jump(1, 40), land(1, 90, 305)]
    A = [call(P + "step 60 right", acts=[0]), call(P + "step 40 jump", acts=[60]), call(P + "step 40 right", acts=[100]), call(P + "look")]
    m = metrics.main(mk(E, [rec(200, "right")], agent=A, wall=[wl(0, 60), wl(60, 40), wl(100, 40)]), 0)
    assert m["decisions_to_target"] == 2 and m["decisions"] == 3
def test_no_agent_is_none():  # a missing agent.jsonl must not read as 0 decisions / $0
    m = metrics.main(mk([ev(5, "run_end")], [rec(5)]), 0)
    assert m["decisions"] is None and m["cost"] is None and m["tool_calls"] is None and m["invalid_rate"] is None
def test_acts_without_wall_fails():
    assert raises(lambda: metrics.main(mk([ev(5, "run_end")], [rec(5)], agent=[call(P + "step 5", acts=[0])]), 0))

# --- bad inputs fail loudly
def test_loud_failures():
    assert raises(lambda: metrics.main(mk([], []), 0))  # empty inputs
    assert raises(lambda: metrics.main(mk([ev(50, "run_end")], [rec(5)]), 0))  # events past the end of inputs (truncated inputs.jsonl)
    assert raises(lambda: metrics.main(mk([jump(1, 3), jump(1, 4)], [rec(10)]), 0))  # duplicate flight ids
    assert raises(lambda: metrics.main(mk([], [rec(5)]), 10))  # run shorter than the base tick

# --- analyze.py
INF = float("inf")
def test_analyze_none_handling():
    R = [{"arm": "A", "attempts_to_target": None, "max_hold": None, "progress_x": None, "status": "ok"}, {"arm": "A", "attempts_to_target": 3, "max_hold": 20, "progress_x": 5.5},
         {"arm": "A", "attempts_to_target": 1, "max_hold": 9, "status": "INVALID_model"}, {"arm": "A", "attempts_to_target": 1, "status": "unknown_model"}]
    assert analyze.vals(R, "A", "attempts_to_target") == [INF, 3.0]  # never reached = censored; invalid rows dropped
    assert analyze.vals(R, "A", "max_hold") == [20.0]  # no jumps = unknown, not +inf
    assert analyze.vals(R, "A", "progress_x") == [0.0, 5.5]
def test_analyze_md_counts_valid_only():
    R = [{"arm": "N", "target_reached": True, "status": "ok"}, {"arm": "N", "target_reached": True, "status": "INVALID_model"}]
    assert analyze.md(R, ["max_hold"]).split("\n")[2].startswith("| N | 1 | 1/1 |")
def test_analyze_stats():  # hand values: x=[1,2] vs y=[3,4]: 6 relabelings, 2 as extreme (the two perfect splits) -> p 1/3; delta -1
    assert abs(analyze.mwu_exact([1, 2], [3, 4]) - 1 / 3) < 1e-12 and analyze.cliff([1, 2], [3, 4]) == -1
    assert analyze.cliff([2, 2], [2, 2]) == 0 and analyze.mwu_exact([2, 2], [2, 2]) == 1  # all tied
    assert analyze.cliff([5, INF], [INF, INF]) == -0.5  # pairs: 5<inf x2 (-1 each), inf==inf x2 (0): -2/4
    assert analyze.quant([1, 2, 3, 4], .5) == 2.5 and analyze.quant([1, 2, INF, INF], .25) == 1.75 and analyze.quant([1, INF], .5) == INF
    lo, hi = analyze.boot_ci([1, 2, 3, 4, 5], [4, 5, 6, 7, 8]); assert -1 <= lo < hi <= 1 and analyze.boot_ci([1, 2, 3, 4, 5], [4, 5, 6, 7, 8]) == (lo, hi)

# --- block_a.py behaviour
def J(x, hold, run, land_xy, flight=1): return {"flight": flight, "x": x, "hold": hold, "run": run, "land": land_xy and (land_xy[0], land_xy[1], 0)}
def test_block_a():
    m = {"deaths": [1], "jumps": [J(420, 10, False, (440, 126)),  # zone, back on the ground at 44.0 <= 46.0: miss
                                   J(425, 14, False, (440, 126)),  # hold +4: shift; also a miss
                                   J(425, 14, True, (440, 126)),  # run toggled: shift; miss
                                   J(415, 14, True, (440, 126)),  # same hold and run, but 1.0 tile further back (41.5 <= 42.5 - 1.0): shift; miss
                                   J(415, 15, True, (500, 126)),  # hold +1 only, same run, same x: no shift (this one lands past: not a miss)
                                   J(100, 10, True, (150, 126)),  # outside the zone: ignored by miss/shift
                                   J(479, 10, True, None), J(480, 10, True, (440, 126)),
                                   J(470, 10, True, (440, 126))]}  # 47.9 in the zone, no land: not a miss; 48.0 outside; the last zone jump is a miss with no successor: in misses, not misses_followed
    b = block_a.behaviour(m)
    assert b["misses"] == 5 and b["misses_followed"] == 4 and b["shifts_after_miss"] == 3 and b["variety10"] == 2 and b["deaths"] == 1  # holds {10,14,14,14,15,10,10,10,10}//4 = {2,3}

if __name__ == "__main__":
    ts = sorted((k, f) for k, f in globals().items() if k.startswith("test_") and callable(f))
    for k, f in ts: f(); print("ok", k)
    print(len(ts), "tests passed")
