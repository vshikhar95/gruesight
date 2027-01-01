#!/usr/bin/env python3
"""A person plays Brogue in a window, and the result is an ordinary gruesight run.

  python3 gruesight/record.py --seed 500

The game's own keys, the same commands a model has (? in the game lists them). They play the game only from the keyboard: the mouse, saving, quitting (Q),
the autopilot (A) and running with Shift do nothing. Close the window to stop.
With --config a person plays for the goal and the limits a model gets ([store] goal, lose, tick_budget): the window closes when the run is over.
The keys go through `gruesight session`, the run is replayed, and every state hash of the live game must match.
Needs the gruesight program on the PATH, or its path in GRUESIGHT. Stdlib only."""
import argparse, json, os, re, shutil, subprocess, sys, tempfile, time, tomllib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
KEYS = "Arrow keys move, y u b n move diagonally (up-left, up-right, down-left, down-right). Walk into a monster to attack it.\n" \
       "x explores by itself, > goes to stairs down you have seen; press them twice, the first press only shows the way.\n" \
       "i shows your items; a uses one, e puts one on, r takes it off, t throws, d drops: then press the item's letter.\n" \
       "To aim: arrows or Tab, then Enter. z rests a turn, Z rests until healthy, s searches, ? lists all keys.\n" \
       "The mouse does nothing here. When the game asks: y or n. Esc closes a list. Close the window to stop."


def rows(path):
    return [json.loads(l) for l in open(path) if l.strip()]


def read_config(path):
    """What the run's config says the person should know before the window opens."""
    with open(path, "rb") as f:
        store = tomllib.load(f).get("store", {})
    if "step_budget" in store:
        sys.exit("record: %s has a step_budget, but a person plays key by key and has no steps; limit the run with tick_budget (one tick is one key)" % path)
    return store


def play(pt, a, dirty, raw):
    """Opens the window and hands every key to `gruesight session` as it is pressed, so the run ends by its own goal, loss or limit. Returns the exit codes of the window and of the session, what the session printed and its errors."""
    here = os.path.dirname(raw)
    with open(os.path.join(here, "out"), "w+") as out, open(os.path.join(here, "err"), "w+") as err:
        cmd = [pt, "session", ROOT, "--seed", str(a.seed), *dirty, *(["--config", os.path.abspath(a.config)] if a.config else [])]
        s = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=out, stderr=err, text=True)
        window = subprocess.Popen(["sh", "gruesight/run.sh", "--live", str(a.seed), raw] + ([a.keys] if a.keys else []), cwd=ROOT)
        keys, hashed, at = 0, -1, 0   # keys sent, the last tick whose hash the live game wrote, the place in its file
        while True:
            closed, over = window.poll() is not None, s.poll() is not None   # asked before reading, so nothing written before the end is missed
            new = ""
            if os.path.exists(raw):
                with open(raw) as f:
                    f.seek(at); new = f.read()
                new = new[:new.rfind("\n") + 1]; at += len(new)
            for r in map(json.loads, new.splitlines()):
                hashed = r.get("tick", hashed)
                if "button" in r and not over:
                    try:
                        s.stdin.write("hold %s 1\n" % r["button"]); s.stdin.flush(); keys += 1
                    except BrokenPipeError:
                        over = True
            if closed:
                break
            if over and hashed >= keys:
                window.terminate()   # the run is over, and the live game has written its state after the last key
            time.sleep(0.02)
        try:
            s.stdin.write("quit\n"); s.stdin.close()
        except BrokenPipeError:
            pass
        s.wait(); out.seek(0); err.seek(0)
        return window.returncode, s.returncode, out.read(), err.read()


def main():
    q = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    q.add_argument("--seed", type=int, required=True); q.add_argument("--allow-dirty", action="store_true")
    q.add_argument("--config", help="the run's config, the same file a model's run is made with")
    q.add_argument("--keys", help="play these letters without a window (tests)")
    a = q.parse_args()
    pt = os.environ.get("GRUESIGHT") or shutil.which("gruesight") or sys.exit("record: set GRUESIGHT to the gruesight program")
    dirty = ["--allow-dirty"] if a.allow_dirty else []
    if not dirty and subprocess.run(["git", "status", "--porcelain"], cwd=ROOT, capture_output=True, text=True).stdout.strip():
        sys.exit("record: the game folder has uncommitted changes, so the run could not name what it was played on")
    raw = os.path.join(tempfile.mkdtemp(prefix="gruesight-record-"), "live.jsonl")
    store = read_config(a.config) if a.config else {}
    print(KEYS, flush=True)
    if store.get("goal"):
        print("Goal: %s" % store.get("goal_text", store["goal"]))
    if store.get("tick_budget"):
        print("You have %d keys." % store["tick_budget"])
    sys.stdout.flush()
    code, failed, out, err = play(pt, a, dirty, raw)
    live = rows(raw) if os.path.exists(raw) else []
    held = [r["button"] for r in live if "button" in r]
    m = re.search(r"^run (\S+)", out, re.M)
    if failed or not m:
        sys.exit("record: gruesight session failed; the keys are in %s\n%s%s" % (raw, out[-800:], err[-800:]))
    if not held:
        sys.exit("record: nothing was played (the game ended with code %d)" % code)
    run = os.path.normpath(os.path.join(ROOT, m.group(1)))
    trace = rows(os.path.join(run, "trace.jsonl")); end = trace[-1]; played = end["tick"]   # keys pressed after the run's end are not part of it
    shutil.copy(raw, os.path.join(run, "live.jsonl"))
    with open(os.path.join(run, "human.json"), "w") as f:
        json.dump({"player": "human", "ticks": played, "recorder": "gruesight/record.py"}, f)
    r = subprocess.run([pt, "replay", run], capture_output=True, text=True)
    if r.returncode:
        sys.exit("record: the replay failed\n%s%s" % (r.stdout[-800:], r.stderr[-800:]))
    core = {h["tick"]: h["hash"] for h in rows(os.path.join(run, "hashes.jsonl"))}
    mine = {h["tick"]: h["hash"] for h in live if "hash" in h}
    bad = sorted(t for t in core if t in mine and core[t] != mine[t])
    if bad or end["kind"] != "run_end" or played not in core or played not in mine:
        sys.exit("record: the run differs from what was played, first at key %s; the run is %s" % (bad[0] if bad else played, run))
    for e in (r for r in trace if r.get("kind") in ("depth", "death")):
        print("key %4d: %s" % (e["tick"], "died" if e["kind"] == "death" else "on " + e["data"]["place"].lower().replace("depth", "level")))
    ends = {"goal_reached": "goal reached", "lost": "lost", "tick_budget": "out of keys", "quit": "stopped by you"}
    print("run %s\n%s after %d keys, replay ok, %d state hashes compared" % (run, ends.get(end["data"]["reason"], end["data"]["reason"]), played, len(set(core) & set(mine))))


if __name__ == "__main__":
    main()
