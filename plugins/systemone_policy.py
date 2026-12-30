#!/usr/bin/env python3
"""Policy plugin for "System One" decision models:
systemone_policy.py [--url URL] [--openrouter | --nvidia] [--act] [--history] [--timeout S] <input.json> <output.json>   |   --self-test

Combos input (has "actions"): POST {model, state, questions:{action:{type:"choice", instructions, criteria}}}; reads
answers.action.choice (+ confidence: probabilities[choice], else answer_confidence, else confidence).
Buttons input (has "buttons"): ONE request with one {type:"noul", instructions} question per allowed button, keyed by
the button name (any non-empty string is accepted); each answer's `noul` is p(yes) = p_hold; writes
{"hold": {button: p >= 0.5}, "probabilities": {button: p}} and leaves `confidence` to the core. Env: PLAYTRACE_MODEL, SYSTEMONE_URL (default Ollama's /v1/systemone), SYSTEMONE_API_KEY
(optional bearer). --openrouter: URL is OpenRouter's decisions endpoint, bearer is OPENROUTER_API_KEY, and only
`:free` models are allowed. --nvidia: URL is NVIDIA's hosted decisions endpoint (free), bearer is NVIDIA_API_KEY;
its request and reply have their own shape, translated in to_nvidia / from_nvidia (choice questions only, so use
`--action-space combos`). --act leaves out "none" and "keep", for a turn-based game where
waiting without a key does nothing. --history sends every action so far with what changed after it, not only the last 4
changes; it keeps them in history.jsonl beside the input file, and drops the oldest past HISTORY_CHARS. An out-of-list choice is written through so autoplay counts it invalid.
"""
import json
import os
import random
import sys
import time
import urllib.error
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import common

DEFAULT_URL = "http://127.0.0.1:11434/v1/systemone"
OPENROUTER_URL = "https://openrouter.ai/api/alpha/decisions"
NVIDIA_URL = "https://integrate.api.nvidia.com/v1/decisions"
HISTORY_CHARS = 200_000  # with the observation this stays under the 131,072 tokens NVIDIA's endpoint takes
BUSY, RETRY_WAITS = (429, 502, 503), (2, 4, 8, 16, 30, 30, 30)  # a refused request would cost the game a key, so wait and send it again
INSTRUCTIONS = "Which action should the player take next to make progress toward the goal?"


def describe(a):
    if a == "none":
        return "release all buttons"
    if a == "keep":
        return "keep holding the previous buttons"
    return f"hold {a} for the next interval"


def state_text(inp):
    held = inp.get("held")
    return (f"Goal: {inp.get('goal')}\nSummary: {inp.get('summary') or '(none)'}\n\n"
            f"Observation:\n{common.render_observation(inp.get('observation'))}\n\n"
            f"Recent changes:\n{common.render_deltas(inp.get('deltas'), 4)}\n\n"
            f"Currently held: {', '.join(held) if held else 'none'}")


def build_buttons_body(inp, model):
    held = ", ".join(inp["held"]) or "none"
    q = {b: {"type": "noul", "instructions": f"Should the player hold {b} for the next 0.25 s to progress toward the goal? Currently held: {held}"}
         for b in inp["buttons"]}
    return {"model": model, "state": state_text(inp), "questions": q}


def parse_buttons(data, buttons):
    """-> {button: p_hold}; raises on errors, refusals and missing or out-of-range answers."""
    msg = error_text(data)
    if msg:
        raise RuntimeError(msg)
    answers = data.get("answers") if isinstance(data, dict) else None
    if not isinstance(answers, dict):
        raise RuntimeError("no answers in the response")
    out = {}
    for b in buttons:
        a = answers.get(b)
        if not isinstance(a, dict):
            raise RuntimeError(f"no answer for button {b!r}")
        if a.get("type") == "refusal":
            raise RuntimeError("model refused: " + str(a.get("reason") or a.get("refusal") or "")[:150])
        p = _num(a.get("noul"))
        if p is None or not 0 <= p <= 1:
            raise RuntimeError(f"answer for {b!r} has no noul in 0..1")
        out[b] = p
    return out


def newer(delta):
    """A change without the lines it replaced: the entry before already shows them."""
    return {**delta, "lines": {k: v for k, v in delta["lines"].items() if k != "removed"}} if isinstance(delta.get("lines"), dict) else delta


def remember(path, inp):
    """The history file with the last action and the changes since the call before added, as text, oldest first."""
    past = [json.loads(l) for l in open(path)] if os.path.exists(path) else []
    seen = past[-1]["tick"] if past else -1
    if inp.get("last_action") and inp["tick"] > seen:  # a retry of the same decision adds nothing
        new = [d for d in inp.get("deltas") or [] if d.get("tick", 0) > seen]
        past.append({"tick": inp["tick"], "text": f"{inp['last_action']} -> " + ("; ".join(t for t in (common.render_delta(newer(d)) for d in new) if " " in t) or "nothing changed")})  # a bare "t62" is a tick on which nothing changed
        with open(path, "a") as f:
            f.write(json.dumps(past[-1]) + "\n")
    lines, size = [], 0
    for p in reversed(past):
        size += len(p["text"]) + 1
        if size > HISTORY_CHARS:
            lines.append(f"({len(past) - len(lines)} earlier actions left out)")
            break
        lines.append(p["text"])
    return "\n".join(reversed(lines)) or "(none)"


def build_body(inp, model, act=False, history=None):
    state = (f"Goal: {inp.get('goal')}\nSummary: {inp.get('summary') or '(none)'}\n\n"
             f"Observation:\n{common.render_observation(inp.get('observation'))}\n\n"
             + (f"Recent changes:\n{common.render_deltas(inp.get('deltas'), 4)}" if history is None else f"Everything so far, each action and what changed after it:\n{history}") + f"\n\nLast action: {inp.get('last_action')}")
    crit = {a: f"press {a}" if act else describe(a) for a in inp["actions"] if not act or a not in ("none", "keep")}
    return {"model": model, "state": state,
            "questions": {"action": {"type": "choice", "instructions": INSTRUCTIONS, "criteria": crit}}}


def post(url, body, key, timeout):
    h = {"Content-Type": "application/json"}
    if key:
        h["Authorization"] = "Bearer " + key
    req = urllib.request.Request(url, json.dumps(body).encode(), h)
    for wait in (*RETRY_WAITS, None):
        try:
            with urllib.request.urlopen(req, timeout=timeout) as r:
                return json.load(r)
        except urllib.error.HTTPError as e:  # error bodies carry {"error":..} or {"detail":..}; headers are never echoed
            if e.code in BUSY and wait is not None:
                time.sleep(wait * random.uniform(0.5, 1))
                continue
            try:
                data = json.load(e)
            except Exception:
                data = {}
            raise RuntimeError(f"HTTP {e.code}: {error_text(data) or e.reason}") from None


def to_nvidia(body):
    """Our request in the shape NVIDIA's endpoint takes: `input`, and a list of named questions with a list of choices."""
    qs = [{"type": "choice", "name": n, "instructions": q["instructions"], "choices": [{"value": k, "description": d} for k, d in q["criteria"].items()]}
          for n, q in body["questions"].items()]
    return {"model": body["model"], "input": body["state"], "questions": qs}


def from_nvidia(data):
    """Its reply in the shape parse() reads: answers by name, probabilities as a map."""
    if not isinstance(data, dict) or not isinstance(data.get("answers"), list):
        return data
    out = {}
    for a in data["answers"]:
        a = dict(a)
        if isinstance(a.get("probabilities"), list):
            a["probabilities"] = {p["value"]: p["probability"] for p in a["probabilities"]}
        out[a.get("name")] = a
    return {**data, "answers": out}


def error_text(data):
    if not isinstance(data, dict):
        return None
    for k in ("error", "detail"):
        if data.get(k):
            v = data[k]
            if isinstance(v, dict):
                v = v.get("message") or json.dumps(v)
            elif not isinstance(v, str):
                v = json.dumps(v)
            return v
    return None


def parse(data, allowed=None):
    """-> (choice, confidence-or-None, probabilities-or-None); raises on errors, refusals and missing answers."""
    msg = error_text(data)
    if msg:
        raise RuntimeError(msg)
    ans = ((data.get("answers") or {}).get("action")) if isinstance(data, dict) else None
    if not isinstance(ans, dict):
        raise RuntimeError("no answers.action in the response")
    if ans.get("type") == "refusal":
        raise RuntimeError("model refused: " + str(ans.get("reason") or ans.get("refusal") or "")[:150])
    if not isinstance(ans.get("choice"), str):
        raise RuntimeError("no answers.action.choice in the response")
    probs = restrict(ans.get("probabilities"), allowed)
    return ans["choice"], pick_confidence(ans, probs), probs


def restrict(probs, allowed):
    """Probabilities over the allowed actions only: a map with other keys is filtered and renormalized, else passed through."""
    if not isinstance(probs, dict) or not probs or allowed is None:
        return None
    if any(_num(v) is None for v in probs.values()):
        return None
    if all(k in allowed for k in probs):
        return probs
    kept = {k: v for k, v in probs.items() if k in allowed}
    tot = sum(kept.values())
    return {k: v / tot for k, v in kept.items()} if tot > 0 else None


def _num(v):
    return v if isinstance(v, (int, float)) and not isinstance(v, bool) else None


def pick_confidence(ans, probs):
    """Our comparable signal: probabilities[choice]; else answer_confidence; else confidence (vendor meanings differ)."""
    if probs:
        if abs(sum(v for v in probs.values() if _num(v) is not None) - 1) > 0.05:
            warn("probabilities do not sum to 1 +/- 0.05")
        if _num(probs.get(ans["choice"])) is not None:
            return probs[ans["choice"]]
        warn("choice is missing from probabilities; falling back")
    for k in ("answer_confidence", "confidence"):
        if _num(ans.get(k)) is not None:
            return ans[k]
    return None


def warn(msg):
    print("plugin: warning: " + msg, file=sys.stderr)


def reported(data):
    """`usage` from the response, for servers that send token counts or a price; none is documented, so nothing is assumed."""
    u = data.get("usage") if isinstance(data.get("usage"), dict) else {}
    used = common.usage(data.get("model"), u.get("input_tokens", u.get("prompt_tokens")), u.get("output_tokens", u.get("completion_tokens")), u.get("cost"))
    return {"usage": used} if used else {}


def decide(inp, model, url, key, timeout, openrouter=False, nvidia=False, act=False, history=None):
    if openrouter and not (model or "").endswith(":free"):
        raise RuntimeError(f"--openrouter only allows models ending in ':free', got {model!r}")
    if not model:
        raise RuntimeError("PLAYTRACE_MODEL is not set")
    if nvidia and "buttons" in inp:
        raise RuntimeError("--nvidia answers one choice at a time: run autoplay with --action-space combos")
    if "buttons" in inp:
        data = post(url, build_buttons_body(inp, model), key, timeout)
        probs = parse_buttons(data, inp["buttons"])
        return {"hold": {b: p >= 0.5 for b, p in probs.items()}, "probabilities": probs, **reported(data)}
    body = build_body(inp, model, act, history)
    data = from_nvidia(post(url, to_nvidia(body), key, timeout)) if nvidia else post(url, body, key, timeout)
    choice, conf, probs = parse(data, inp["actions"])
    out = {"action": choice, **reported(data)}
    if conf is not None:
        out["confidence"] = conf
    if probs:
        out["probabilities"] = probs
    return out


def run(argv, env=os.environ):
    url = env.get("SYSTEMONE_URL") or DEFAULT_URL
    key, timeout, openrouter, nvidia, act, history, rest = env.get("SYSTEMONE_API_KEY"), 30.0, False, False, False, False, []
    it = iter(argv)
    for a in it:
        if a == "--openrouter":
            openrouter = True
        elif a == "--nvidia":
            nvidia = True
        elif a == "--act":
            act = True
        elif a == "--history":
            history = True
        elif a in ("--url", "--timeout"):
            v = next(it, None)
            if v is None:
                common.die(f"{a} needs a value")
            if a == "--url":
                url = v
            else:
                timeout = float(v)
        else:
            rest.append(a)
    if len(rest) != 2:
        common.die("usage: systemone_policy.py [--url URL] [--openrouter | --nvidia] [--act] [--history] [--timeout S] <input.json> <output.json>")
    if openrouter:
        url, key = OPENROUTER_URL, env.get("OPENROUTER_API_KEY")
        if not key:
            common.die("--openrouter needs OPENROUTER_API_KEY in the environment")
    if nvidia:
        url, key = url if "--url" in argv else NVIDIA_URL, env.get("NVIDIA_API_KEY")
        if openrouter or not key:
            common.die("--nvidia needs NVIDIA_API_KEY in the environment, and not --openrouter")
    try:
        inp = common.load(rest[0])
        past = remember(os.path.join(os.path.dirname(os.path.abspath(rest[0])), "history.jsonl"), inp) if history else None
        res = decide(inp, env.get("PLAYTRACE_MODEL"), url, key, timeout, openrouter, nvidia, act, past)
    except Exception as e:  # message only: never the request headers
        common.die(f"{type(e).__name__}: {e}"[:300].replace("\n", " "))
    common.write(rest[1], res)


def _self_test():
    import http.server
    import subprocess
    import tempfile
    import threading

    seen = []
    replies = {}
    busy = [(429, {}), (502, {})]
    global RETRY_WAITS

    class H(http.server.BaseHTTPRequestHandler):
        def log_message(self, *a):
            pass

        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            seen.append((self.headers.get("Authorization"), body))
            code, rep = busy.pop() if body["model"] == "busy" and busy else replies[body["model"]]
            b = json.dumps(rep).encode()
            self.send_response(code)
            self.send_header("Content-Length", str(len(b)))
            self.end_headers()
            self.wfile.write(b)

    def ans(**kw):
        return (200, {"answers": {"action": dict({"type": "choice"}, **kw)}})

    replies.update({"ok": ans(choice="right+jump", confidence=0.8), "noconf": ans(choice="none"),
                    "bad": ans(choice="fly"), "err": (400, {"error": "boom"}), "detail": (422, {"detail": [{"msg": "x"}]}),
                    "refuse": ans(type="refusal"), "missing": (200, {"answers": {}}), "x:free": ans(choice="keep")})
    laya = {"choice": "attack", "probabilities": {"right": .1635, "left": .1123, "jump": .1163, "attack": .3257, "none": .2823},
            "confidence": .0592, "answer_confidence": .3257, "action": {"act_probability": 1.0}}
    replies.update({"laya": ans(**laya), "nop": ans(choice="a", answer_confidence=.4, confidence=.1),
                    "onlyc": ans(choice="a", confidence=.1),
                    "miss": ans(choice="a", probabilities={"b": 1.0}, answer_confidence=.4),
                    "sum": ans(choice="a", probabilities={"a": .5, "b": .2})})
    srv = http.server.HTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{srv.server_port}/v1/systemone"
    inp = {"goal": "g", "summary": "s", "observation": {"text": "obs"}, "deltas": [{"tick": 1}], "last_action": "none",
           "actions": ["none", "keep", "right", "right+jump"]}
    d = decide(inp, "ok", url, "sekrit", 5)
    assert d == {"action": "right+jump", "confidence": 0.8}, d
    auth, body = seen[-1]
    assert auth == "Bearer sekrit" and body["model"] == "ok"
    q = body["questions"]["action"]
    assert q["type"] == "choice" and q["instructions"] == INSTRUCTIONS
    assert list(q["criteria"]) == inp["actions"] and q["criteria"]["none"] == "release all buttons"
    assert "Goal: g" in body["state"] and "obs" in body["state"] and "t1" in body["state"]
    r = decide(dict(inp, actions=list(laya["probabilities"])), "laya", url, None, 5)
    assert r["confidence"] == .3257 and r["probabilities"] == laya["probabilities"], r
    r = decide(dict(inp, actions=["none", "keep", "attack"]), "laya", url, None, 5)  # restricted to the allowed actions
    assert set(r["probabilities"]) == {"none", "attack"} and abs(sum(r["probabilities"].values()) - 1) < 1e-9, r
    replies["busy"], n, waits, RETRY_WAITS = replies["ok"], len(seen), RETRY_WAITS, (0, 0)
    assert decide(inp, "busy", url, None, 5) == d and len(seen) == n + 3  # refused twice, then answered
    busy.extend([(429, {})] * 3)
    try:
        decide(inp, "busy", url, None, 5)
        raise AssertionError("busy")
    except RuntimeError as e:
        assert "HTTP 429" in str(e) and not busy, e
    RETRY_WAITS = waits
    ab = dict(inp, actions=["a", "b"])
    assert decide(ab, "nop", url, None, 5)["confidence"] == .4 and decide(ab, "onlyc", url, None, 5)["confidence"] == .1
    assert decide(ab, "miss", url, None, 5)["confidence"] == .4 and decide(ab, "sum", url, None, 5)["confidence"] == .5
    replies["priced"] = (200, dict(ans(choice="none")[1], model="m-1", usage={"prompt_tokens": 9, "completion_tokens": 1, "cost": 0.001}))
    assert decide(inp, "priced", url, None, 5)["usage"] == {"model": "m-1", "input_tokens": 9, "output_tokens": 1, "cost_usd": 0.001}
    assert decide(inp, "noconf", url, None, 5) == {"action": "none"} and seen[-1][0] is None
    assert decide(inp, "bad", url, None, 5) == {"action": "fly"}  # passed through; autoplay marks it invalid
    for m, frag in (("err", "boom"), ("detail", "msg"), ("refuse", "refused"), ("missing", "no answers.action")):
        try:
            decide(inp, m, url, "sekrit", 5)
            raise AssertionError(m)
        except RuntimeError as e:
            assert frag in str(e) and "sekrit" not in str(e), (m, e)
    for m in ("ok", "", None):  # :free guard (checked before any request)
        n = len(seen)
        try:
            decide(inp, m, url, "k", 5, openrouter=True)
            raise AssertionError(m)
        except RuntimeError as e:
            assert "':free'" in str(e) or "PLAYTRACE_MODEL" in str(e)
        assert len(seen) == n
    assert decide(inp, "x:free", url, "k", 5, openrouter=True) == {"action": "keep"}
    with tempfile.TemporaryDirectory() as td:  # --history: every action with its changes, once each
        h = os.path.join(td, "history.jsonl")
        step = lambda tick, last, **kw: dict(inp, tick=tick, last_action=last, deltas=[{"tick": t, "events": [f"e{t}"]} for t in range(max(1, tick - 7), tick + 1)])
        assert remember(h, dict(inp, tick=0, last_action=None, deltas=[])) == "(none)"
        remember(h, step(1, "up")); remember(h, step(1, "up"))
        text = remember(h, step(2, "left"))
        assert text.count("->") == 2 and text.index("up ->") < text.index("left ->") and text.count("e1") == 1, text
        assert "e1" in build_body(inp, "ok", history=text)["state"] and "Recent changes" not in build_body(inp, "ok", history=text)["state"]
    # end to end through argv/env, --url flag and output file
    with tempfile.TemporaryDirectory() as td:
        i, o = os.path.join(td, "i.json"), os.path.join(td, "o.json")
        common.write(i, inp)
        env = {"PLAYTRACE_MODEL": "ok", "PATH": os.environ.get("PATH", "")}
        subprocess.run([sys.executable, __file__, "--url", url, i, o], env=env, check=True)
        assert common.load(o) == {"action": "right+jump", "confidence": 0.8}
        env["PLAYTRACE_MODEL"] = "nope"
        p = subprocess.run([sys.executable, __file__, "--openrouter", i, o], env=dict(env, OPENROUTER_API_KEY="k"), capture_output=True, text=True)
        assert p.returncode == 1 and "':free'" in p.stderr and "k" != p.stderr.strip()
    # buttons mode: one request, one noul question per button
    replies["btn"] = (200, {"answers": {"right": {"type": "noul", "noul": 0.9818}, "left": {"type": "noul", "noul": 0.5, "confidence": 0.1},
                                        "jump": {"type": "noul", "noul": 0.0003}}})
    replies["btnmiss"] = (200, {"answers": {"right": {"type": "noul", "noul": 0.9}}})
    replies["btnrange"] = (200, {"answers": {b: {"type": "noul", "noul": 1.5} for b in ("right", "left", "jump")}})
    replies["btnref"] = (200, {"answers": {b: {"type": "refusal"} for b in ("right", "left", "jump")}})
    binp = {"goal": "g", "summary": "s", "observation": {"text": "obs"}, "deltas": [{"tick": 1}], "buttons": ["right", "left", "jump"], "held": ["right"]}
    n = len(seen)
    d = decide(binp, "btn", url, None, 5)
    assert len(seen) == n + 1, "one request for all buttons"
    assert d == {"hold": {"right": True, "left": True, "jump": False}, "probabilities": {"right": 0.9818, "left": 0.5, "jump": 0.0003}}, d
    q = seen[-1][1]["questions"]
    assert list(q) == binp["buttons"] and all(v["type"] == "noul" for v in q.values())
    assert "hold left for the next 0.25 s" in q["left"]["instructions"] and "Currently held: right" in q["left"]["instructions"]
    assert "Currently held: right" in seen[-1][1]["state"]
    for m, frag in (("btnmiss", "no answer for button 'left'"), ("btnrange", "noul in 0..1"), ("btnref", "refused"), ("err", "boom")):
        try:
            decide(binp, m, url, None, 5)
            raise AssertionError(m)
        except RuntimeError as e:
            assert frag in str(e), (m, e)
    replies["b:free"] = replies["btn"]  # --openrouter sends the same multi-question body
    assert decide(binp, "b:free", url, "k", 5, openrouter=True) == d and seen[-1][1]["questions"] == q and seen[-1][0] == "Bearer k"
    # NVIDIA's shape: a list of questions with choices in, a list of answers out
    replies["nv"] = (200, {"answers": [{"type": "choice", "name": "action", "choice": "right", "confidence": .7,
                                        "probabilities": [{"value": "right", "probability": .7}, {"value": "none", "probability": .3}]}], "usage": {"input_tokens": 9, "output_tokens": 1}})
    d = decide(inp, "nv", url, "k", 5, nvidia=True)
    assert d["action"] == "right" and d["confidence"] == .7 and d["probabilities"] == {"right": .7, "none": .3} and d["usage"]["input_tokens"] == 9, d
    body = seen[-1][1]
    assert set(body) == {"model", "input", "questions"} and "Goal: g" in body["input"] and seen[-1][0] == "Bearer k"
    assert [c["value"] for c in body["questions"][0]["choices"]] == inp["actions"] and body["questions"][0]["name"] == "action"
    decide(inp, "nv", url, "k", 5, nvidia=True, act=True)
    assert seen[-1][1]["questions"][0]["choices"] == [{"value": a, "description": f"press {a}"} for a in ("right", "right+jump")]
    try:
        decide(binp, "nv", url, "k", 5, nvidia=True)
        raise AssertionError("buttons with --nvidia")
    except RuntimeError as e:
        assert "combos" in str(e)
    srv.shutdown()
    print("ok")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        _self_test()
    else:
        run(sys.argv[1:])
