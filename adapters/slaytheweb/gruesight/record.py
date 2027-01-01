#!/usr/bin/env python3
"""A person plays Slay the Web in their browser, and the result is an ordinary gruesight run.

  python3 gruesight/record.py --seed 20000

The page is the game's own. Every choice made in it is sent as the same button a model presses (card2, enemy1,
end_turn, path3, pick1, rest ...) to `gruesight session`, and the page shows the state those buttons led to. Undo and
the console do nothing. Press Ctrl-C here to stop; the run also ends by itself when it is won, lost or out of presses.
With --config a person plays for the goal and the limits a model gets ([store] goal, lose, tick_budget).
The run is then replayed, and every state hash seen while playing must match.
Needs the gruesight program on the PATH, or its path in GRUESIGHT. Needs what build.sh needs. Stdlib only."""
import argparse, functools, http.server, json, os, re, shutil, signal, subprocess, sys, tempfile, threading, time, tomllib, webbrowser

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)


def rows(path):
    return [json.loads(l) for l in open(path) if l.strip()]


def buttons(view, action):
    """The presses that do what the page's action does. `view` is the adapter's state. Nothing: not a choice of the player."""
    g, kind = view["g"], action.get("type")
    dungeon, room = g["dungeon"], g["dungeon"]["graph"][g["dungeon"]["y"]][g["dungeon"]["x"]]["room"]
    index = lambda cards: next((i + 1 for i, c in enumerate(cards) if c["id"] == action["card"]["id"]), None)
    upgradable = [c for c in g["deck"] if not c.get("upgraded")]
    if kind == "playCard":
        i = index(g["hand"])
        living = [j for j, m in enumerate(room.get("monsters", [])) if m["currentHealth"] > 0]
        target = re.fullmatch(r"enemy(\d+)", action.get("target") or "")
        two = action["card"].get("target") == "enemy" and len(living) > 1 and target
        return [f"card{i}", *([f"enemy{int(target[1]) + 1}"] if two else [])] if i else []
    if kind == "endTurn":
        return ["end_turn"]
    if kind == "addCardToDeck":
        i = index(view["rewards"])
        return [f"pick{i}"] if i else []
    if kind == "makeCampfireChoice":
        return ["rest"] if action.get("choice") == "rest" else []  # the other choices were pressed with their card
    if kind in ("upgradeCard", "removeCard"):
        i = index(upgradable)
        return ["upgrade" if kind == "upgradeCard" else "remove", f"pick{i}"] if i else []
    if kind == "move":
        move, here = action["move"], dungeon["graph"][dungeon["y"]][dungeon["x"]]
        if move["y"] != dungeon["y"] + 1:
            return []
        ahead = [col for col, n in enumerate(dungeon["graph"][move["y"]]) if n["id"] in here["edges"]]
        if move["x"] not in ahead:
            return []
        return [f"path{ahead.index(move['x']) + 1}"]
    return []


class Child:
    """A program spoken to line by line, in its own process group so Ctrl-C reaches only this one."""

    def __init__(self, cmd, **kw):
        self.p = subprocess.Popen(cmd, stdin=subprocess.PIPE, text=True, start_new_session=True, **kw)

    def say(self, line):
        try:
            self.p.stdin.write(line + "\n")
            self.p.stdin.flush()
        except (BrokenPipeError, ValueError):
            pass


class Live:
    """The adapter that the page is drawn from, and the session that records."""

    def __init__(self, pt, a, budget, out):
        self.lock, self.budget, self.tick, self.hashes, self.id, self.over = threading.Lock(), budget, 0, {}, 0, False
        self.adapter = Child(["sh", os.path.join(HERE, "run.sh")], cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        cmd = [pt, "session", ROOT, "--seed", str(a.seed), *(["--allow-dirty"] if a.allow_dirty else []), *(["--config", os.path.abspath(a.config)] if a.config else [])]
        self.session = Child(cmd, stdout=out, stderr=out)
        self.out = out.name
        self.call(op="hello")
        self.call(op="reset", seed=a.seed, start="default", settings={})

    def call(self, **request):
        self.id += 1
        self.adapter.say(json.dumps({"id": self.id, **request}))
        reply = json.loads(self.adapter.p.stdout.readline())
        if "ok" not in reply:
            raise RuntimeError(f"adapter: {reply.get('error')}")
        return reply["ok"]

    def recorded(self, tick):
        """Waits until the session has answered this press. False: the run had already ended, so the press is not in it."""
        until = time.time() + 30
        while time.time() < until:
            ended = self.session.p.poll() is not None  # asked before reading, so nothing written before the end is missed
            with open(self.out) as f:
                if any(int(n) >= tick for n in re.findall(r"^tick (\d+)$", f.read(), re.M)):
                    return True
            if ended:
                return False
            time.sleep(0.02)
        raise RuntimeError("the session did not record the press")

    def view(self):
        view = json.loads(self.call(op="state_dump")["dump"])["game"]
        dungeon = view["g"]["dungeon"]
        boss = dungeon["graph"][-1][0]["room"]
        won = all(m["currentHealth"] < 1 for m in boss["monsters"])
        self.over = self.over or won or view["g"]["player"]["currentHealth"] < 1 or (self.budget is not None and self.tick >= self.budget) or self.session.p.poll() is not None
        return {**view, "over": self.over}

    def press(self, action):
        with self.lock:
            view = self.view()
            for button in buttons(view, action):
                if self.over:
                    break
                self.session.say(f"hold {button} 1")
                if not self.recorded(self.tick + 1):  # the page never gets ahead of the run
                    self.over = True
                    view = self.view()
                    break
                self.tick = self.call(op="step", buttons=[button], frames=1)["tick"]
                self.hashes[self.tick] = self.call(op="state_hash")["hash"]
                view = self.view()
            return view


class Handler(http.server.SimpleHTTPRequestHandler):
    live = None

    def log_message(self, *args):
        pass

    def send(self, body, kind):
        self.send_response(200)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(body)))
        self.send_header("cache-control", "no-store")
        # the page may talk to this server only, so nothing about the run leaves the machine (pictures and sounds still load)
        self.send_header("content-security-policy", "connect-src 'self'")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path = self.path.split("?")[0].split("#")[0]
        if path == "/pt/state":
            with self.live.lock:
                return self.send(json.dumps(self.live.view()).encode(), "application/json")
        if path == "/pt/live.js":
            return self.send(open(os.path.join(HERE, "live.js"), "rb").read(), "text/javascript")
        if path in ("/", "/index.html"):
            page = open(os.path.join(self.directory, "index.html"), "rb").read()
            return self.send(page.replace(b"<head>", b'<head><script src="/pt/live.js"></script>', 1), "text/html; charset=utf-8")
        return super().do_GET()

    def do_POST(self):
        # only the page itself may press buttons, not some other site open in the same browser
        if self.path != "/pt/action" or self.headers.get("origin") != f"http://{self.headers.get('host')}":
            return self.send_error(403)
        action = json.loads(self.rfile.read(int(self.headers["content-length"])))
        self.send(json.dumps(self.live.press(action)).encode(), "application/json")


def check(pt, run, seen, pressed):
    """Replays the run and compares every hash it has with the ones seen while playing. Returns how many."""
    r = subprocess.run([pt, "replay", run], capture_output=True, text=True)
    if r.returncode:
        sys.exit("record: the replay failed\n%s%s" % (r.stdout[-800:], r.stderr[-800:]))
    core = {h["tick"]: h["hash"] for h in rows(os.path.join(run, "hashes.jsonl"))}
    bad = sorted(t for t in core if t in seen and core[t] != seen[t])
    if bad or pressed not in core or pressed not in seen:
        sys.exit("record: the run differs from what was played, first at press %s; the run is %s" % (bad[0] if bad else pressed, run))
    return len(set(core) & set(seen))


def main():
    q = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    q.add_argument("--seed", type=int, required=True)
    q.add_argument("--config", help="the run's config, the same file a model's run is made with")
    q.add_argument("--allow-dirty", action="store_true")
    q.add_argument("--port", type=int, default=0)
    q.add_argument("--no-browser", action="store_true", help="only print the address (tests)")
    a = q.parse_args()
    pt = os.environ.get("GRUESIGHT") or shutil.which("gruesight") or sys.exit("record: set GRUESIGHT to the gruesight program")
    if not a.allow_dirty and subprocess.run(["git", "status", "--porcelain"], cwd=ROOT, capture_output=True, text=True).stdout.strip():
        sys.exit("record: the game folder has uncommitted changes, so the run could not name what it was played on")
    store = {}
    if a.config:
        with open(a.config, "rb") as f:
            store = tomllib.load(f).get("store", {})
        if "step_budget" in store:
            sys.exit("record: a person plays press by press; limit the run with tick_budget (one tick is one press)")
    print("Building the game's page (only the first time takes a while)...", flush=True)
    build = subprocess.run(["sh", os.path.join(HERE, "build.sh")], stdout=subprocess.PIPE, text=True)
    if build.returncode:
        sys.exit("record: no page to play in")
    out = tempfile.NamedTemporaryFile("w+", prefix="gruesight-record-", suffix=".log", delete=False)
    live = Handler.live = Live(pt, a, store.get("tick_budget"), out)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", a.port), functools.partial(Handler, directory=os.path.join(build.stdout.strip(), "dist")))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = "http://127.0.0.1:%d/" % server.server_address[1]
    if store.get("goal"):
        print("Goal: %s" % store.get("goal_text", store["goal"]))
    if store.get("tick_budget"):
        print("You have %d presses (a card, an enemy, end turn, a room... each is one)." % store["tick_budget"])
    print("Play at %s and press Play. Ctrl-C here stops and saves." % url, flush=True)
    stop = threading.Event()
    signal.signal(signal.SIGINT, lambda *_: stop.set())
    signal.signal(signal.SIGTERM, lambda *_: stop.set())
    if not a.no_browser:
        webbrowser.open(url)
    while not stop.wait(0.5):
        if live.over or live.session.p.poll() is not None:
            stop.wait(3)  # the last screen is loaded before the server goes
            break
    with live.lock:
        live.over, pressed = True, live.tick
        live.session.say("quit")
        try:
            live.session.p.stdin.close()
        except BrokenPipeError:  # the run had already ended, and the session with it
            pass
        live.session.p.wait()
        live.call(op="quit")
    server.shutdown()
    out.seek(0)
    said = out.read()
    m = re.search(r"^run (\S+)", said, re.M)
    if live.session.p.returncode or not m:
        sys.exit("record: gruesight session failed\n" + said[-1500:])
    run = os.path.normpath(os.path.join(ROOT, m.group(1)))
    if not pressed:
        sys.exit("record: nothing was played")
    compared = check(pt, run, live.hashes, pressed)
    trace = rows(os.path.join(run, "trace.jsonl"))
    end = next((r["data"]["reason"] for r in trace if r.get("kind") == "run_end"), "stopped")
    seen = {r["kind"] for r in trace if r.get("type") == "event"}
    end = "won" if "won" in seen else "lost" if "death" in seen else end
    ends = {"won": "you won", "goal_reached": "goal reached", "lost": "you died", "tick_budget": "out of presses", "quit": "stopped by you"}
    print("run %s\n%s after %d presses, replay ok, %d state hashes compared" % (run, ends.get(end, end), pressed, compared))


if __name__ == "__main__":
    main()
