"""The playtest review end to end on a made-up game and a local stand-in for the models."""
import http.server
import json
import pathlib
import subprocess
import sys
import tempfile
import threading
import unittest

HERE = pathlib.Path(__file__).parent
ADAPTER = '''import json, sys
t = 0
for line in sys.stdin:
    r = json.loads(line); op = r["op"]; ok = {}
    if op == "hello": ok = {"game": "toy", "buttons": ["right"], "tick_rate": 1}
    if op == "step": t += r["frames"]
    if op == "perceive": ok = {"text": f"at {t}\\nour words", "lines": [{"source": "game", "text": f"at {t}"}, {"source": "authored", "text": "our words"}]}
    print(json.dumps({"id": r["id"], "ok": ok}), flush=True)
'''
RENDER = '''import os, sys
run, spec = sys.argv[1:]
os.makedirs(run + "/frames", exist_ok=True)
for t in spec.split(","): open(f"{run}/frames/{t}.png", "w").write("picture " + t)
'''
CLAUDE = '''import json, sys
m = json.loads(sys.stdin.readline())["message"]["content"]
text = "".join(p.get("text", "") for p in m)
pictures = sum(p["type"] == "image" and p["source"]["media_type"] == "image/png" for p in m)
r = {"verdict": "shown", "kind": "game", "reason": f"{pictures} pictures"} if "try to disprove" in text else {"moments": ["A9"], "findings": [{"kind": "game", "title": "T", "what": "w", "moments": ["A9"]}] if pictures else []}
print(json.dumps({"type": "system"}))
print(json.dumps({"type": "result", "is_error": "opus" in sys.argv, "result": "not signed in" if "opus" in sys.argv else json.dumps(r)}))
'''


class PlaytestTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = pathlib.Path(self._tmp.name)
        game, run = self.tmp / "game", self.tmp / "run"
        (game / "src").mkdir(parents=True)
        run.mkdir()
        (game / "src/adapter.py").write_text(ADAPTER)
        (game / "src/render.py").write_text(RENDER)
        (game / "playtrace.toml").write_text(
            f'workdir = "src"\nadapter = ["{sys.executable}", "adapter.py"]\n'
            f'[renderer]\nframes = ["{sys.executable}", "{{workdir}}/render.py"]\n'
        )
        kinds = [{"kind": "death", "standard": "fail", "fields": {}}]
        trace = [
            {"type": "header", "seed": 1, "start": "new", "event_kinds": kinds},
            {"type": "event", "tick": 6, "kind": "death", "data": {}},
            {"type": "event", "tick": 6, "kind": "decision", "data": {"action": "why the player did it"}},
            {"type": "event", "tick": 6, "kind": "undeclared", "data": {}},
        ]
        (run / "trace.jsonl").write_text("\n".join(map(json.dumps, trace)))
        (run / "inputs.jsonl").write_text("\n".join(json.dumps({"buttons": ["right"], "frames": 2}) for _ in range(6)))
        self.asked = []
        asked = self.asked

        class Model(http.server.BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                asked.append(body)
                parts = body["messages"][0]["content"]
                text = "".join(p.get("text", "") for p in parts)
                if "try to disprove" in text:
                    r = {"verdict": "not shown" if "Wrong" in text else "shown", "kind": "adapter", "reason": "seen <b>"}
                elif "Group the ones" in text:
                    r = {"same": [[0, 2], [7, 1], "x"]}
                elif "Pick up to" in text:
                    r = {"moments": ["A9", "Z9", "A999"]}
                else:
                    f = {"kind": "game", "what": "w", "moments": ["A9"]}
                    r = {
                        "findings": [
                            {**f, "title": "Good"},
                            {**f, "title": "Wrong"},
                            {**f, "title": "Good again"},
                            {**f, "title": "Not shown to it", "moments": ["A10"]},
                            {**f, "title": "Kind", "kind": "other"},
                        ],
                        "works_well": [],
                        "cant_tell": ["feel"],
                    }
                status = 422 if body["model"] == "refuses" else 200
                out = json.dumps({"choices": [{"message": {"content": "Here: " + json.dumps(r)}}]}).encode()
                self.send_response(status)
                self.send_header("Content-Length", str(len(out)))
                self.end_headers()
                self.wfile.write(out)

        self.srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model)
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()

    def tearDown(self):
        self.srv.shutdown()
        self.srv.server_close()
        self._tmp.cleanup()

    def go(self, playtrace="true", model="m", reviewer=None):
        reviewer = reviewer or f'url = "http://127.0.0.1:{self.srv.server_port}"'
        (self.tmp / "p.toml").write_text(
            f'game = "game"\ngoal = "g"\nroles = ["designer"]\n'
            f'[[runs]]\ndir = "run"\nplayer = "person"\n'
            f'[reviewer]\n{reviewer}\nmodel = "{model}"\n'
        )
        return subprocess.run(
            [sys.executable, str(HERE / "playtest.py"), str(self.tmp / "p.toml"), str(self.tmp / "out")],
            capture_output=True,
            text=True,
            env={"PLAYTRACE": playtrace, "PATH": "/usr/bin:/bin"},
        )

    def test_findings_need_a_picture_and_pass_a_check(self):
        p = self.go()
        self.assertEqual(p.returncode, 0, p.stderr)
        r = json.loads((self.tmp / "out/review.json").read_text())["reviews"][0]
        self.assertEqual([f["title"] for f in r["findings"]], ["Good", "Wrong", "Good again"])
        self.assertEqual([f["title"] for f in r["dropped"]], ["Not shown to it", "Kind"])
        self.assertEqual(r["asked"], [["A", 9]])  # moments that don't exist are ignored
        # the start, the end, the death with the two moments before it, and the one asked for
        self.assertEqual({x.stem for x in (self.tmp / "out/pictures").iterdir()}, {"A0", "A2", "A4", "A6", "A9", "A12"})
        page = (self.tmp / "out/review.html").read_text()
        self.assertTrue(
            page.index("Problems with our text")
            < page.index("Good")
            < page.index("Claims the check rejected (1)")
            < page.index("Wrong")
        )
        self.assertIn("seen &lt;b&gt;", page)
        self.assertEqual(page.count("<article>"), 2)
        self.assertEqual(page.count("Good again"), 1)  # merged into the first
        self.assertFalse((self.tmp / "run/frames").exists(), "the recording must stay as it was")

    def test_the_log_holds_the_games_words_not_ours(self):
        self.go()
        log = (self.tmp / "out/runs.md").read_text()
        self.assertIn("[A6] right x2 | EVENT death; undeclared | at 6", log)
        self.assertNotIn("our words", log)
        self.assertNotIn("why the player", log)

    def test_the_check_sees_what_the_player_was_told_between_two_inputs(self):
        self.go()
        checks = [t for b in self.asked if "try to disprove" in (t := b["messages"][0]["content"][0]["text"])]
        self.assertTrue(checks)
        self.assertTrue(all("[A0] start" in t and "[A12]" in t for t in checks), "the check needs the whole run")
        self.assertTrue(all("[A9] right x1 | at 9" in t and "text-only player at A9:\nat 9\nour words" in t for t in checks))

    def test_a_run_that_does_not_replay_stops_the_review(self):
        p = self.go(playtrace="false")
        self.assertNotEqual(p.returncode, 0)
        self.assertIn("does not replay as recorded", p.stderr)
        self.assertFalse(self.asked)

    def test_a_refusal_is_not_sent_again(self):
        p = self.go(model="refuses")
        self.assertEqual(p.returncode, 1)
        self.assertIn("HTTP 422", p.stderr)
        self.assertEqual(len(self.asked), 1)

    def _run_claude_review(self, model):
        cli = self.tmp / "claude"
        cli.write_text(f"#!{sys.executable}\n" + CLAUDE)
        cli.chmod(0o755)
        p = self.go(model=model, reviewer=f'cli = "{cli}"')
        self.assertFalse(self.asked, "nothing may go to a web API")
        return p

    def test_claude_code_can_review_sonnet(self):
        p = self._run_claude_review("sonnet")
        self.assertEqual(p.returncode, 0, p.stderr)
        (f,) = json.loads((self.tmp / "out/review.json").read_text())["reviews"][0]["findings"]
        self.assertEqual(f["check"], {"verdict": "shown", "kind": "game", "reason": "1 pictures"})

    def test_claude_code_can_review_opus_refusal(self):
        p = self._run_claude_review("opus")
        self.assertEqual(p.returncode, 1)
        self.assertIn("not signed in", p.stderr)
        self.assertNotIn("trying again", p.stderr)


if __name__ == "__main__":
    unittest.main()
