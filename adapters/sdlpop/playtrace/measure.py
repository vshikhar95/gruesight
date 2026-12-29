#!/usr/bin/env python3
"""Measurement driver for PLAYTRACE_NOTES.md section 6. Talks to the adapter directly
(JSON lines on stdin/stdout) so it can use the debug_set placement op, which the core
CLI cannot send. Usage: python3 playtrace/measure.py <scenario>   (run from the repo root)

Scenarios: jumpup1, jumpup2, runjump, standjump, fall
Each prints one line per tick: tick room col row x y frame action fall_y hp alive."""
import json, re, subprocess, sys

class A:
    def __init__(s, start="1"):
        s.p = subprocess.Popen(["sh", "playtrace/run.sh"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        s.n = 0
        s.call("hello"); s.call("reset", seed=1, start=start)
    def call(s, op, **kw):
        s.n += 1
        s.p.stdin.write(json.dumps(dict(id=s.n, op=op, **kw)) + "\n"); s.p.stdin.flush()
        r = json.loads(s.p.stdout.readline())
        assert "ok" in r, r
        return r["ok"]
    def set(s, **kw): s.call("debug_set", **kw)
    def tile(s, room, row, col, t): s.set(tile_room=room, tile_row=row, tile_col=col, tile_type=t)
    def kid(s, x, y, d=0): s.set(kid_x=x, kid_y=y, kid_dir=d)
    def step(s, n=1, *btn):
        ev = s.call("step", frames=n, buttons=list(btn))["events"]
        return s.look(), ev
    def look(s):
        r = s.call("perceive", mode="assisted"); t = r["text"]
        st = [e for e in r["entities"] if e["id"] == "prince"][0]["state"]
        m = re.search(r"fall_y=(\d+)", t); fy = int(m.group(1)) if m else -1
        m = re.search(r"room (\d+)[.)]", t); room = int(m.group(1)) if m else -1
        return dict(tick=r["tick"], room=room, col=st["col"], row=st["row"], x=st["x"], y=st["y"], frame=st["frame"], action=st["action"], fall_y=fy, hp=st["hp"], alive=st["alive"], pose=(re.search(r"facing \w+, ([a-z ]+)", t) or re.search(r"(fallen)", t)).group(1))
    def close(s): s.p.stdin.write(json.dumps(dict(id=0, op="quit")) + "\n"); s.p.stdin.flush()

def show(d, ev=()):
    print("t=%(tick)d room=%(room)d c%(col)d r%(row)d x=%(x)d y=%(y)d fr=%(frame)d ac=%(action)d fall_y=%(fall_y)d hp=%(hp)d alive=%(alive)d %(pose)s" % d,
          " ".join(e["kind"] + str(e["data"]) for e in ev if e["kind"] not in ("sound",)))

def arena(a, floor_rows, gap=()):
    """Room 1 of level 1: every tile empty, then floor on the given (row, col) cells."""
    for r in range(3):
        for c in range(10): a.tile(1, r, c, 0)
    for r, c in floor_rows: a.tile(1, r, c, 1)

Y = {0: 55, 1: 118, 2: 181}   # y_land[row + 1], src/data.h:506

def jumpup(ledge_row, label):
    """Kid on row 2 facing right, floor along row 2; ledge floor in `ledge_row` at cols 5..9 (col 4 above the Kid empty).
    Tries every x across col 4: press up(+shift) for 1 tick, hold shift 14 ticks, then up (climb) and report."""
    print(label)
    for x in range(114, 128):
        a = A(); fl = [(2, c) for c in range(10)] + [(ledge_row, c) for c in range(5, 10)]
        arena(a, fl); a.kid(x, Y[2], 0)
        tr = []
        for i in range(40):
            d, ev = a.step(1, "up", "shift") if i == 0 else a.step(1, "shift") if i < 14 else a.step(1, "up") if i < 22 else a.step(1)
            tr.append(d)
        a.close()
        hang = [t for t in tr if t["pose"] in ("hanging", "hanging on a ledge")] or [t for t in tr if "hang" in t["pose"]]
        print("x=%d poses=%s min_y=%d final r%d y=%d %s" % (x, sorted(set(t["pose"] for t in tr)), min(t["y"] for t in tr), tr[-1]["row"], tr[-1]["y"], "HUNG tick %d y=%d row %d" % (hang[0]["tick"], hang[0]["y"], hang[0]["row"]) if hang else "no hang"))
    a = A(); arena(a, [(2, c) for c in range(10)] + [(ledge_row, c) for c in range(5, 10)]); a.kid(126, Y[2], 0)
    for i in range(36):
        d, ev = a.step(1, "up", "shift") if i == 0 else a.step(1, "shift") if i < 14 else a.step(1, "up") if i < 22 else a.step(1)
        show(d, ev)
    a.close()

def run_to(a, gap_cols, floor_row, kid_col, hold, jump_after):
    arena(a, [(floor_row, c) for c in range(10) if c not in gap_cols] + [(2, c) for c in range(10)])
    a.kid(kid_col * 14 + 58 + 7, Y[floor_row], 0)

def runjump():
    # row 1 corridor, gap of width W starting at col 4; row 2 all floor below (a fall shows as row 2). Press right for k ticks, then right+up.
    for W in (1, 2, 3, 4, 5):
        res = []
        for k in range(5, 22):
            a = A(); gap = set(range(4, 4 + W))
            arena(a, [(1, c) for c in range(10) if c not in gap] + [(2, c) for c in range(10)])
            a.kid(0 * 14 + 58 + 7, Y[1], 0)
            tr = []
            for i in range(70):
                d, ev = a.step(1, "right", "up") if i == k else a.step(1, "right") if i < k else a.step(1)
                tr.append(d)
            a.close()
            f34 = [t for t in tr if t["frame"] == 34]
            if not f34: continue
            f34 = f34[0]; f44 = [t for t in tr if t["frame"] in (43, 44)]
            if not f44: res.append((k, f34["tick"], f34["x"], -1, -1, "jump cut short")); continue
            f44 = f44[-1]
            peak = min(t["y"] for t in tr if t["tick"] <= f44["tick"] + 2)
            end = tr[-1]
            res.append((k, f34["tick"], f34["x"], f44["x"], peak, "CLEARED" if end["row"] == 1 and end["x"] > 58 + 14 * (4 + W) else "fell(r%d)" % end["row"]))
        print("W=%d" % W)
        for r in res: print("  k=%d takeoff t=%d x=%d  frame44 x=%d  peak_y=%d  %s" % r)

def standjump():
    # row 1 corridor, gap of width W starting at col 4 (x 114..), Kid standing facing right at various x in col 3; right+up for 1 tick.
    for W in (1, 2, 3):
        for x in range(100, 114, 2):
            a = A(); gap = set(range(4, 4 + W))
            arena(a, [(1, c) for c in range(10) if c not in gap] + [(2, c) for c in range(10)])
            a.kid(x, Y[1], 0)
            tr = []
            for i in range(40):
                d, ev = a.step(1, "right", "up") if i == 0 else a.step(1)
                tr.append(d)
            a.close()
            f = [t for t in tr if t["frame"] in (16, 17)][:1]; land = [t for t in tr if t["frame"] == 27][:1]
            end = tr[-1]
            print("W=%d start_x=%d frame16 t=%s x=%s, frame27 x=%s peak_y=%d  final r%d x=%d %s" % (W, x, f and f[0]["tick"], f and f[0]["x"], land and land[0]["x"], min(t["y"] for t in tr), end["row"], end["x"], "CLEARED" if end["row"] == 1 and end["x"] > 58 + 14 * (4 + W) else "fell"))

def fall():
    # row 0 floor cols 0..3; col 4..9 empty in row 0; the landing floor is in row `r` of room 1 (r = 1, 2) or row 0 of room 2 (r = 3)
    for rows in (1, 2, 3, 4):
        a = A()
        for r in range(3):
            for c in range(10): a.tile(1, r, c, 0)
        for c in range(4): a.tile(1, 0, c, 1)
        for r in range(3):
            for c in range(10): a.tile(2, r, c, 0)
        # landing tile at column 4 of the Nth row below row 0
        if rows <= 2: a.tile(1, rows, 4, 1)
        elif rows == 3: a.tile(2, 0, 4, 1)
        else: a.tile(2, 1, 4, 1)
        a.kid(3 * 14 + 58 + 7, Y[0], 0)
        print("--- landing %d row(s) below" % rows)
        prev = None
        for i in range(60):
            d, ev = a.step(1, "right") if i < 6 else a.step(1)
            show(d, ev)
            if d["row"] != 0 or d["room"] != 1 or i > 6:
                pass
        a.close()

if __name__ == "__main__":
    {"jumpup1": lambda: jumpup(1, "ledge 1 row up"), "jumpup2": lambda: jumpup(0, "ledge 2 rows up (row 1 empty above the Kid)"),
     "runjump": runjump, "standjump": standjump, "fall": fall}[sys.argv[1]]()
