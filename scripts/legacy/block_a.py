#!/usr/bin/env python3
"""Block A (2026-11-28) behaviour tables for the Mari0 pipe-3 notes retest (stdlib only).
usage: block_a.py <label>=<ledger.jsonl>:<player-model>:<notebook-dir> ...   -> markdown on stdout, rows JSON on stderr
env: GAME_DIR = the game directory (needed when a notebook-dir is given)

Definitions (tenths of tiles in events; pipe 3 = cols 46-47, 4 tall):
  zone jump   a jump takeoff with 40.0 <= x < 48.0 (after pipe 2, before pipe 3's right edge)
  miss        a zone jump that lands back on the ground (y >= 11.5) at x <= 46.0 (blocked by the pipe's left face)
  shift       (misses_followed = misses with a next zone jump) the next zone jump after a miss changes hold by >= 4 frames, toggles the run button, or takes off >= 1.0 tile
              further back (a longer run-up)
  variety     distinct 4-frame hold buckets among the first 10 jumps (holds of jumps that have one)
  note status `playtrace notes --check --json` per note: consistent / contradicted / unchecked (no claim)
"""
import json, subprocess, sys, os, statistics
HERE = os.path.dirname(os.path.abspath(__file__))
PT = os.path.join(HERE, "..", "..", "target", "release", "playtrace")

def metrics(run, player):
    out = subprocess.run([sys.executable, "-I", os.path.join(HERE, "metrics.py"), run, "0", "--target=pipe3", f"--player={player}"],
                         capture_output=True, text=True, check=True).stdout
    return json.loads(out)

def behaviour(m):
    z = [j for j in m["jumps"] if 400 <= j["x"] < 480]
    miss = lambda j: j["land"] is not None and j["land"][1] >= 115 and j["land"][0] <= 460
    misses = sum(1 for j in z if miss(j)); followed = shifts = 0  # followed: misses that have a next zone jump to compare with
    for a, b in zip(z, z[1:]):
        if not miss(a): continue
        followed += 1
        dh = (a["hold"] is not None and b["hold"] is not None and abs(a["hold"] - b["hold"]) >= 4)
        if dh or a["run"] != b["run"] or b["x"] <= a["x"] - 10: shifts += 1
    first = [j["hold"] for j in m["jumps"][:10] if j["hold"] is not None]
    return {"misses": misses, "misses_followed": followed, "shifts_after_miss": shifts, "variety10": len({h // 4 for h in first}),
            "run_share": round(sum(j["run"] for j in m["jumps"]) / len(m["jumps"]), 2) if m["jumps"] else None,
            "deaths": len(m["deaths"])}

def notes(nb):
    game = os.environ.get("GAME_DIR") or sys.exit("block_a.py: set GAME_DIR to the game directory")
    try:
        out = subprocess.run([PT, "notes", game, "--notebook", nb, "--check", "--json"], capture_output=True, text=True).stdout
        return [{"id": e["entry"]["id"], "status": e["status"], "claim": e["entry"].get("claim"), "fact": e["entry"]["fact"]}
                for e in (json.loads(l) for l in out.splitlines() if l.strip())]
    except (ValueError, OSError):
        return None

def main():
    rows, books = [], {}
    for spec in sys.argv[1:]:
        label, rest = spec.split("=", 1)
        ledger, player, nbdir = rest.split(":")
        for l in open(ledger):
            x = json.loads(l)
            m = metrics(x["run"], player)
            r = {"set": label, "arm": x["arm"], "seed": x["cid"].rstrip("hsrv"), "run": os.path.basename(x["run"]), "cost": x["cost"],
                 "status": m["status"], "reached": m["target_reached"], "pipe3_attempts": m["pipe3_attempts"],
                 "ticks": m["ticks_to_target"], "notes_cmds": m["notes_cmds"], "decisions": m["decisions"],
                 "progress_x": m["progress_x"], "tokens_per_obs": m["tokens_per_observation"], **behaviour(m)}
            rows.append(r)
        if nbdir != "-":
            for f in sorted(os.listdir(nbdir)):
                if f.endswith(".jsonl"): books[(label, f)] = notes(os.path.join(nbdir, f))
    print(json.dumps(rows), file=sys.stderr)
    cols = ["set", "arm", "seed", "status", "cost", "reached", "pipe3_attempts", "ticks", "misses", "shifts_after_miss", "variety10",
            "run_share", "deaths", "notes_cmds", "decisions", "progress_x", "tokens_per_obs"]
    print("| " + " | ".join(cols) + " |"); print("|" + "---|" * len(cols))
    for r in rows:
        print("| " + " | ".join("" if r[c] is None else (f"{r[c]:.3f}" if isinstance(r[c], float) and c == "cost" else str(r[c])) for c in cols) + " |")
    print()
    for (label, arm) in sorted({(r["set"], r["arm"]) for r in rows}):
        v = [r for r in rows if r["set"] == label and r["arm"] == arm and r["status"] == "ok"]
        if not v: continue
        med = lambda k: statistics.median([r[k] for r in v if r[k] is not None]) if any(r[k] is not None for r in v) else None
        ms = sum(r["misses_followed"] for r in v); sh = sum(r["shifts_after_miss"] for r in v)
        print(f"- {label} {arm}: n={len(v)} valid, reached {sum(r['reached'] for r in v)}/{len(v)}, median pipe-3 attempts {med('pipe3_attempts')}, "
              f"median ticks {med('ticks')}, shifts after miss {sh}/{ms}, median variety10 {med('variety10')}, "
              f"mean cost ${statistics.mean(r['cost'] or 0 for r in v):.3f}, median tokens/obs {med('tokens_per_obs')}")
    print()
    for (label, f), b in sorted(books.items()):
        if b is None: print(f"- notebook {label}/{f}: unreadable"); continue
        print(f"- notebook {label}/{f}: {len(b)} notes")
        for n in b: print(f"  - {n['id']} {n['status']} claim={n['claim']}: {n['fact']}")

if __name__ == "__main__":
    main()
