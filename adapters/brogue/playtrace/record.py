#!/usr/bin/env python3
"""A person plays Brogue in a window, and the result is an ordinary playtrace run.

  python3 playtrace/record.py --seed 500

Only the keys a model has: arrows or h j k l to move, y u b n (or the numpad) for diagonals, z to rest a turn, Z to rest until healthy, s to search;
when the game asks something, Enter, Space or y for yes, Esc or n for no. Close the window to stop.
The keys go through `playtrace session`, the run is replayed, and every state hash of the live game must match.
Needs the playtrace program on the PATH, or its path in PLAYTRACE. Stdlib only."""
import argparse, itertools, json, os, re, shutil, subprocess, sys, tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
KEYS = "Arrow keys move, y u b n move diagonally (up-left, up-right, down-left, down-right), s searches.\n" \
       "z rests one turn; Z (with Shift) rests until you are healthy or an enemy comes into view.\n" \
       "Walk into a monster to attack it. When the game asks: Enter for yes, Esc for no. Close the window to stop."


def rows(path):
    return [json.loads(l) for l in open(path) if l.strip()]


def main():
    q = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    q.add_argument("--seed", type=int, required=True); q.add_argument("--allow-dirty", action="store_true")
    q.add_argument("--keys", help="play these letters without a window (tests)")
    a = q.parse_args()
    pt = os.environ.get("PLAYTRACE") or shutil.which("playtrace") or sys.exit("record: set PLAYTRACE to the playtrace program")
    dirty = ["--allow-dirty"] if a.allow_dirty else []
    if not dirty and subprocess.run(["git", "status", "--porcelain"], cwd=ROOT, capture_output=True, text=True).stdout.strip():
        sys.exit("record: the game folder has uncommitted changes, so the run could not name what it was played on")
    raw = os.path.join(tempfile.mkdtemp(prefix="playtrace-record-"), "live.jsonl")
    print(KEYS, flush=True)
    code = subprocess.run(["sh", "playtrace/run.sh", "--live", str(a.seed), raw] + ([a.keys] if a.keys else []), cwd=ROOT).returncode
    live = rows(raw) if os.path.exists(raw) else []
    held = [r["button"] for r in live if "button" in r]
    if not held:
        sys.exit("record: nothing was played (the game ended with code %d)" % code)
    lines = "".join("hold %s %d\n" % (b, len(list(g))) for b, g in itertools.groupby(held)) + "quit\n"
    s = subprocess.run([pt, "session", ROOT, "--seed", str(a.seed), *dirty], input=lines, capture_output=True, text=True)
    m = re.search(r"^run (\S+)", s.stdout, re.M)
    if s.returncode or not m:
        sys.exit("record: playtrace session failed; the keys are in %s\n%s%s" % (raw, s.stdout[-800:], s.stderr[-800:]))
    run = os.path.normpath(os.path.join(ROOT, m.group(1)))
    shutil.copy(raw, os.path.join(run, "live.jsonl"))
    with open(os.path.join(run, "human.json"), "w") as f:
        json.dump({"player": "human", "ticks": len(held), "recorder": "playtrace/record.py"}, f)
    r = subprocess.run([pt, "replay", run], capture_output=True, text=True)
    if r.returncode:
        sys.exit("record: the replay failed\n%s%s" % (r.stdout[-800:], r.stderr[-800:]))
    core = {h["tick"]: h["hash"] for h in rows(os.path.join(run, "hashes.jsonl"))}
    mine = {h["tick"]: h["hash"] for h in live if "hash" in h}
    bad = sorted(t for t in core if t in mine and core[t] != mine[t])
    if bad or len(held) not in core or len(held) not in mine:
        sys.exit("record: the run differs from what was played, first at key %s; the run is %s" % (bad[0] if bad else len(held), run))
    events = [r for r in rows(os.path.join(run, "trace.jsonl")) if r.get("kind") in ("depth", "death")]
    for e in events:
        print("key %4d: %s" % (e["tick"], "died" if e["kind"] == "death" else "on " + e["data"]["place"].lower().replace("depth", "level")))
    print("run %s\n%d keys, replay ok, %d state hashes compared" % (run, len(held), len(set(core) & set(mine))))


if __name__ == "__main__":
    main()
