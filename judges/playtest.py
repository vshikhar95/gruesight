#!/usr/bin/env python3
"""Playtest review: reviewers in different roles look at recorded runs of one game and list its problems.

    playtest.py <playtest.toml> <out-dir>

It replays every run and checks the recorded hashes, writes down what happened, and draws the game's own screen at chosen
moments, so the review covers what a person would have seen even when the player got only text. Each reviewer first reads
the runs and picks the moments it wants to see, then reports findings. A finding must name at least one picture it was
shown; others are dropped and counted. A second model then checks each finding against its pictures. Works for any game
with an adapter and `[renderer] frames`. Stdlib only.

playtest.toml:
    game = "../games/brogue"            # the fetched game; paths are relative to this file
    goal = "Reach level 2 alive."       # what the players were asked to do
    not_playable = "Items can't be used." # what the adapter leaves out, so nobody blames the game for it
    roles = ["director", "designer"]    # default: all of playtest_roles.toml
    pictures = 8                        # how many extra moments each reviewer may ask for
    [[runs]]
    dir = "../runs/20261229T163203Z-s500"
    player = "person"                   # what reviewers are told; leave names out
    limit = "none"                      # optional: the limit this player had
    [reviewer]                          # an OpenAI-style chat API and a model that takes images
    url = "https://openrouter.ai/api/v1"
    key_env = "OPENROUTER_API_KEY"
    model = "..."
    [checker]                           # same keys; best a different model
Instead of url and key_env, `cli = "claude"` asks Claude Code on this machine, with the login it already has.
"""
import base64
import concurrent.futures
import hashlib
import html
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
import urllib.error
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
KINDS = {"game": "the game itself", "adapter": "our text, buttons or replay", "player": "a mistake by the player"}
LETTERS = "ABCDEFGHIJKLMNOPQRSTUVWXYZ"


def die(msg):
    sys.exit("playtest: " + msg)


# ---------------------------------------------------------------- evidence


class Adapter:
    def __init__(self, game, argv):
        self.p = subprocess.Popen(argv, cwd=game, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.n = 0

    def call(self, **req):
        self.n += 1
        self.p.stdin.write(json.dumps({"id": self.n, **req}) + "\n")
        self.p.stdin.flush()
        r = json.loads(self.p.stdout.readline() or '{"error": "adapter died"}')
        if "ok" not in r:
            raise RuntimeError(f"adapter: {r}")
        return r["ok"]


def jsonl(path):
    with open(path, encoding="utf-8") as f:
        return [json.loads(line) for line in f if line.strip()]


def said(p):
    """The lines of a perception that come from the game, not from the adapter's author."""
    lines = p.get("lines")
    if not lines:
        return p["text"].splitlines()
    return [x["text"] for x in lines if x.get("source") == "game"]


class Run:
    def __init__(self, name, spec, workdir, argv):
        self.name, self.spec, self.workdir = name, spec, workdir
        head, *events = jsonl(os.path.join(spec["dir"], "trace.jsonl"))
        self.inputs = jsonl(os.path.join(spec["dir"], "inputs.jsonl"))
        self.end = sum(s["frames"] for s in self.inputs)
        self.standard = {k["kind"]: k.get("standard") for k in head.get("event_kinds", [])}
        self.events = [e for e in events if e.get("type") == "event" and e["kind"] not in ("act", "check_failed", "decision", "goal")]  # gruesight's own kinds; the last two are a player's thoughts
        self.head, self.argv, self.lock = head, argv, threading.Lock()
        self.stops = {e["tick"] for e in self.events} | {0, self.end}
        self.replay()

    def look(self, ticks):
        """Have the log and the player's text at these ticks too."""
        with self.lock:
            if not ticks <= self.text.keys():
                self.stops |= ticks
                self.replay()

    def replay(self):
        """Play the inputs again and note, at every change of input and every stop, what is new in the game's own text."""
        head, text, log = self.head, {}, []
        a = Adapter(self.workdir, self.argv)
        self.hello = a.call(op="hello")
        a.call(op="reset", seed=head["seed"], start=head["start"], settings=head.get("settings") or {})
        at, seen = 0, []

        def note(what):
            nonlocal seen
            p = a.call(op="perceive", mode=head.get("mode", "blind"))
            text[at] = p["text"]
            now = said(p)
            new = [x for x in now if x not in seen]
            seen = now
            evs = [e["kind"] + (" " + json.dumps(e["data"]) if e.get("data") else "") for e in self.events if e["tick"] == at]
            log.append(f"[{self.name}{at}] {what}" + (" | EVENT " + "; ".join(evs) if evs else "") + (" | " + " / ".join(new) if new else ""))

        note("start")
        for s in self.inputs:
            left = s["frames"]
            while left:
                n = min([left] + [t - at for t in self.stops if t > at])
                a.call(op="step", buttons=s["buttons"], frames=n)
                at, left = at + n, left - n
                note(f"{'+'.join(s['buttons']) or 'nothing'} x{n}")
        a.call(op="quit")
        self.text, self.log = text, log

    def basic_moments(self):
        """Start, end, every new place, every failure and the two noted moments before it."""
        known = sorted(self.text)
        out = {0, self.end}
        for e in self.events:
            if self.standard.get(e["kind"]) in ("scene", "fail"):
                i = known.index(e["tick"])
                out |= set(known[max(0, i - 2) : i + 1]) if self.standard[e["kind"]] == "fail" else {e["tick"]}
        return out


class Pictures:
    """Draws moments with the game's renderer, in a copy of the run folder so the recording stays as it is."""

    def __init__(self, out, workdir, argv):
        self.out, self.workdir, self.argv, self.done, self.lock = out, workdir, argv, {}, threading.Lock()
        os.makedirs(os.path.join(out, "pictures"), exist_ok=True)

    def draw(self, run, ticks):
        with self.lock:
            self._draw(run, ticks)

    def _draw(self, run, ticks):
        need = sorted(t for t in ticks if (run.name, t) not in self.done)
        if not need:
            return
        copy = os.path.join(self.out, "replay", run.name)
        if not os.path.isdir(copy):
            shutil.copytree(run.spec["dir"], copy, ignore=shutil.ignore_patterns("snapshot", "private", "frames", "play", "cycle"))
        argv = [x.replace("{workdir}", self.workdir) for x in self.argv]
        p = subprocess.run(argv + [copy, ",".join(map(str, need))], cwd=self.workdir, capture_output=True, text=True)
        if p.returncode:
            die(f"renderer failed on run {run.name}: {p.stderr.strip()[-400:]}")
        for t in need:
            to = os.path.join(self.out, "pictures", f"{run.name}{t}.png")
            shutil.move(os.path.join(copy, "frames", f"{t}.png"), to)
            self.done[run.name, t] = to


# ---------------------------------------------------------------- models


class Refused(Exception):
    """The answer is no: don't send it again."""


def b64(path):
    with open(path, "rb") as f:
        return base64.b64encode(f.read()).decode()


def chat(api, parts):
    content = [{"type": "text", "text": x} if isinstance(x, str) else {"type": "image_url", "image_url": {"url": "data:image/png;base64," + b64(x[0])}} for x in parts]
    body = {"model": api["model"], "max_tokens": 16000, "messages": [{"role": "user", "content": content}]}
    key = os.environ.get(api.get("key_env", ""), "")
    req = urllib.request.Request(api["url"].rstrip("/") + "/chat/completions", json.dumps(body).encode(), {"Authorization": "Bearer " + key, "Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=600) as r:
            return json.load(r)["choices"][0]["message"]["content"] or ""
    except urllib.error.HTTPError as e:
        why = f"HTTP {e.code}: {e.read().decode(errors='replace')[:300]}"
        raise (Refused if e.code < 500 and e.code not in (408, 429) else OSError)(why) from None


def claude_code(api, parts):
    """The installed Claude Code answers one message: no tools, no settings, an empty folder, nothing saved."""
    content = [{"type": "text", "text": x} if isinstance(x, str) else {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": b64(x[0])}} for x in parts]
    argv = [api["cli"], "-p", "--model", api["model"], "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--tools", "",
            "--setting-sources", "", "--strict-mcp-config", "--no-session-persistence", "--system-prompt", "You review games from recorded playtests."]
    with tempfile.TemporaryDirectory() as empty:
        try:
            p = subprocess.run(argv, input=json.dumps({"type": "user", "message": {"role": "user", "content": content}}) + "\n", capture_output=True, text=True, cwd=empty, timeout=900)
        except subprocess.TimeoutExpired:
            raise OSError("no answer in 15 minutes") from None
    done = [x for line in p.stdout.splitlines() if line.startswith("{") and (x := json.loads(line)).get("type") == "result"]
    if not done or done[-1].get("is_error"):
        raise Refused(str(done[-1].get("result") if done else p.stderr.strip() or p.stdout.strip())[-300:])
    return done[-1]["result"]


def ask(api, parts):
    """One question with pictures; returns the JSON object in the reply. Busy providers are tried again."""
    why = ""
    for attempt in range(6):
        if attempt:
            print(f"trying again: {api['model']}: {why[:160]}", file=sys.stderr, flush=True)
            time.sleep(min(60, 5 * 2**attempt))
        try:
            text = (claude_code if "cli" in api else chat)(api, parts)
        except Refused as e:
            why = str(e)
            break
        except (OSError, KeyError, IndexError, TypeError, ValueError) as e:
            why = f"{type(e).__name__}: {e}"
            continue
        obj = first_json(text)
        if obj is not None:
            return obj
        why = "no JSON object in the reply: " + text[-300:]
    raise RuntimeError(f"{api['model']}: {why}")


def first_json(text):
    dec, best = json.JSONDecoder(), None
    i = text.find("{")
    while i != -1:
        try:
            obj, n = dec.raw_decode(text, i)
            if isinstance(obj, dict) and (best is None or len(obj) >= len(best)):
                best = obj
            i = text.find("{", n)
        except ValueError:
            i = text.find("{", i + 1)
    return best


# ---------------------------------------------------------------- review


def moment(s, runs):
    """"A12" -> ("A", 12), or None if there is no such moment."""
    s = str(s).strip().strip("[]").replace(" ", "").upper()
    name, t = s[:1], s[1:]
    if name in runs and t.isdigit() and int(t) <= runs[name].end:
        return name, int(t)
    return None


def situation(cfg, runs):
    hello = next(iter(runs.values())).hello
    lines = [f"- Run {r.name}: {r.spec.get('player', 'player')}, limit: {r.spec.get('limit', 'none')}, {r.end} ticks" for r in runs.values()]
    return "\n".join([
        f"Game: {hello['game']}. The players' goal: {cfg['goal']}",
        "The players used it through a test rig that offers only these buttons: " + ", ".join(hello["buttons"]) + ".",
        "What the rig leaves out (never the game's fault): " + cfg.get("not_playable", "nothing known") ,
        "Runs:", *lines,
        "Runs with the same start are the same level with the same dangers, so compare them: what happens to every player says something about the game, what happens to one may only say something about that player. "
        "An AI model playing badly or dying is not by itself a problem with the game.",
        f"A moment is written as the run's letter and the tick, like A12. One second is {hello['tick_rate']} tick(s); in a turn-based game one tick is one key press.",
    ])


def story(runs):
    return "\n\n".join(f"## Run {r.name}: buttons, events and new text on the game's screen\n\n" + "\n".join(r.log) for r in runs.values())


def show(moments, pics):
    """Label and picture for each moment; identical pictures are sent once."""
    parts, sent = [], {}
    for m in sorted(moments):
        sha = hashlib.sha256(open(pics.done[m], "rb").read()).hexdigest()
        label = f"{m[0]}{m[1]}"
        if sha in sent:
            parts.append(f"Moment {label}: the same picture as {sent[sha]}.")
        else:
            sent[sha] = label
            parts += [f"Moment {label}:", (pics.done[m],)]
    return parts


FINDINGS = """Now list the problems you can prove, at most 6, the most important first. Few and certain beats many. Then list up to 3 things that work well.
Rules:
- Look at the pictures: judge what a person would have seen, not only the text.
- Every finding names 1 to 5 moments FROM THE PICTURES ABOVE that show it. A finding without one is thrown away.
- `kind` is "game" for the game itself, "adapter" for the test rig (its text, buttons, or things it leaves out), "player" for a mistake by the player.
- `intended` says how it may be on purpose: this may be a finished, deliberate design. Say "nothing suggests that" if so.
- You can't hear sound, feel the controls or see motion between pictures. Don't guess at them; put what you couldn't judge in `cant_tell`.
Reply with only this JSON:
{"findings": [{"title": "short", "kind": "game|adapter|player", "what": "what happens, in plain words", "moments": ["A12"], "why_it_matters": "...", "intended": "...", "suggestion": "..."}], "works_well": [{"what": "...", "moments": ["A3"]}], "cant_tell": ["..."]}"""


def review(role, spec, cfg, runs, pics, basic):
    intro = f"You are a {spec['title']} reviewing recorded playtests of a game. You did not play.\n\nYou look for:{spec['looks_for']}\n\n{situation(cfg, runs)}\n\n{story(runs)}\n\n"
    n = cfg.get("pictures", 8)
    pick = ask(cfg["reviewer"], [intro + "You will be shown the game's real screen at " + ", ".join(f"{a}{t}" for a, t in sorted(basic)) +
               f". Pick up to {n} more moments you need to see to judge the game in your role; pick neighbouring moments where movement matters." ' Reply with only JSON: {"moments": ["A12", "B7"], "why": "one sentence"}'])
    asked = [m for m in (moment(s, runs) for s in pick.get("moments", [])) if m][:n]
    shown = basic | set(asked)
    for name in {m[0] for m in shown}:
        ticks = {t for a, t in shown if a == name}
        pics.draw(runs[name], ticks)
        runs[name].look(ticks)
    got = ask(cfg["reviewer"], [intro + "The game's real screen at the chosen moments:"] + show(shown, pics) + [FINDINGS])
    kept, dropped = [], []
    for f in got.get("findings", []):
        ms = [m for m in (moment(s, runs) for s in f.get("moments", [])) if m in shown]
        if ms and f.get("kind") in KINDS and f.get("title") and f.get("what"):
            kept.append({**f, "moments": sorted(set(ms)), "role": role})
        else:
            dropped.append(f)
    good = [{**w, "moments": ms} for w in got.get("works_well", []) if (ms := [m for m in (moment(s, runs) for s in w.get("moments", [])) if m in shown])]
    return {"role": role, "asked": asked, "findings": kept, "dropped": dropped, "works_well": good, "cant_tell": got.get("cant_tell", [])}


def check(f, cfg, runs, pics):
    """A second model, shown only this finding, its pictures, what the player was told there and the whole log of those runs."""
    log = story({a: runs[a] for a in sorted({a for a, _ in f["moments"]})})
    told = [f"The text the test rig gave a text-only player at {a}{t}:\n{runs[a].text[t]}" for a, t in f["moments"]]
    q = (f"A reviewer made a claim about a game from recorded playtests. Be skeptical: try to disprove it from the evidence. If the claim is about a run you are not shown, say so, but don't count that against it.\n\n{situation(cfg, runs)}\n\n"
         f"Claim ({f['kind']}): {f['title']}. {f['what']}\n\n{log}\n\n" + "\n\n".join(told) + "\n\nThe game's real screen:")
    got = ask(cfg["checker"], [q] + show(f["moments"], pics) + [
        'Does the evidence show what the claim says, and is the blame right? Reply with only JSON: {"verdict": "shown|partly|not shown", "kind": "game|adapter|player", "reason": "one or two sentences naming what you see"}'])
    if got.get("verdict") not in ("shown", "partly", "not shown"):
        raise RuntimeError(f"checker gave no verdict: {got}")
    return got


def merge(fs, api):
    """Which findings of different reviewers are the same problem: a list of groups. If the model can't say, each stands alone."""
    listed = "\n".join(f"{i}. ({f['kind']}) {f['title']}: {f['what']}" for i, f in enumerate(fs))
    try:
        got = ask(api, ["Several reviewers wrote these findings about one game. Group the ones that describe the same problem, so that fixing one fixes the other. "
                        "Leave merely related ones apart.\n\n" + listed + '\n\nReply with only JSON: {"same": [[0, 4], [2, 7]]}'])
    except RuntimeError as ex:
        print(f"findings not merged: {ex}", file=sys.stderr, flush=True)
        got = {}
    groups, used = [], set()
    for g in got.get("same") or []:
        g = [i for i in dict.fromkeys(g if isinstance(g, list) else []) if isinstance(i, int) and 0 <= i < len(fs) and i not in used]
        if len(g) > 1:
            groups.append(g)
            used |= set(g)
    return groups + [[i] for i in range(len(fs)) if i not in used]


# ---------------------------------------------------------------- report


STYLE = """:root{color-scheme:light dark;--dim:light-dark(#555,#aaa);--line:light-dark(#ccc,#444)}
:root[data-theme=light]{color-scheme:light}:root[data-theme=dark]{color-scheme:dark}
*{box-sizing:border-box}body{font:16px/1.55 system-ui,sans-serif;max-width:1100px;margin:2rem auto;padding:0 1rem;color:light-dark(#14110f,#eee);background:light-dark(#fff,#101418)}
h1{font-size:2.2rem;line-height:1.1}h2{margin-top:3rem}p,li{max-width:70ch}a{color:inherit}.q,figcaption{color:var(--dim);font-size:14px}
article{border-top:1px solid var(--line);padding:1rem 0}.shots{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,420px),1fr));gap:1rem}figure{margin:0}img{width:100%;display:block}
.scroll{overflow-x:auto}table{border-collapse:collapse}td,th{border-bottom:1px solid var(--line);padding:.3rem .8rem .3rem 0;text-align:left;vertical-align:top}"""


def e(s):
    return html.escape(str(s))


def report(out, cfg, runs, reviews, groups, failed, sound):
    """`groups`: lists of findings that are the same problem."""
    def pic(m):
        n = f"{m[0]}{m[1]}"
        return f'<figure><a href="pictures/{n}.png"><img src="pictures/{n}.png" loading="lazy" alt="the game at {n}"></a><figcaption>{n}: {e(runs[m[0]].spec.get("player", "player"))}, tick {m[1]}</figcaption></figure>'

    order = {"shown": 0, "partly": 1, None: 2, "not shown": 3}
    groups = [sorted(g, key=lambda f: order[f["check"].get("verdict")]) for g in groups]
    seen_in = lambda g: sorted({m[0] for f in g for m in f["moments"]})
    groups.sort(key=lambda g: (order[g[0]["check"].get("verdict")], -len(seen_in(g))))

    def article(g):
        f = g[0]
        shots = f["moments"] + [m for x in g[1:] if x["check"].get("verdict") != "not shown" for m in x["moments"] if m not in f["moments"]]
        h = [f"<article><h3>{e(f['title'])}</h3><p>{e(f['what'])}</p><p>{e(f.get('why_it_matters', ''))}</p><div class=shots>", *map(pic, list(dict.fromkeys(shots))[:4]), "</div>",
             f"<p><b>May be on purpose:</b> {e(f.get('intended', ''))}<br><b>Suggestion:</b> {e(f.get('suggestion', ''))}</p><p class=q>Runs in the pictures: {', '.join(seen_in(g))}.</p>"]
        for x in g:
            c = x["check"]
            h.append(f"<p class=q>{e(x['role'])}: \u201c{e(x['title'])}\u201d, at {', '.join(a + str(t) for a, t in x['moments'])}. Check: <b>{e(c.get('verdict', 'not checked'))}</b>. {e(c.get('reason', ''))}</p>")
        return "\n".join(h) + "</article>"

    kinds = list(dict.fromkeys(ev["kind"] for r in runs.values() for ev in r.events if ev["tick"] and ev["kind"] != "run_end"))
    first = lambda r, k: next((ev["tick"] for ev in r.events if ev["kind"] == k and ev["tick"]), "never")
    same = cfg["reviewer"]["model"] == cfg["checker"]["model"]
    h = [f"<!DOCTYPE html><html lang=en><head><meta charset=utf-8><meta name=viewport content='width=device-width'><title>Playtest review</title><style>{STYLE}</style></head><body>",
         f"<h1>Playtest review: {e(next(iter(runs.values())).hello['game'])}</h1><p>Goal: {e(cfg['goal'])}</p>",
         f"<p class=q>Written by {e(cfg['reviewer']['model'])}; each finding checked by {'the same model, asked separately to disprove it' if same else e(cfg['checker']['model'])}. "
         "Advisory: nobody has measured how often these reviewers are right. Every run was replayed and matched its recording.</p>",
         "<h2>Runs</h2><div class=scroll><table><tr><th>run<th>player<th>limit<th>ticks" + "".join(f"<th>first {e(k)}" for k in kinds)]
    h += [f"<tr><td>{r.name}<td>{e(r.spec.get('player', 'player'))}<td>{e(r.spec.get('limit', 'none'))}<td>{r.end}" + "".join(f"<td>{first(r, k)}" for k in kinds) for r in runs.values()]
    h.append("</table></div>")
    refuted = [g for g in groups if g[0]["check"].get("verdict") == "not shown"]
    for kind, label in KINDS.items():
        mine = [g for g in groups if g not in refuted and (g[0]["check"].get("kind") if g[0]["check"].get("kind") in KINDS else g[0]["kind"]) == kind]
        h += [f"<h2>Problems with {label} ({len(mine)})</h2>", *map(article, mine)]
    h += [f"<h2>Claims the check rejected ({len(refuted)})</h2>", *map(article, refuted)]
    h.append("<h2>What works, according to the reviewers (not checked)</h2><ul>" + "".join(f"<li>{e(r['role'])}: {e(w['what'])} ({', '.join(a + str(t) for a, t in w['moments'])})</li>" for r in reviews for w in r["works_well"]) + "</ul>")
    h.append("<h2>What this can't tell</h2><ul>" + ("" if sound else "<li>Sound: this adapter gives none.</li>") + "<li>How the controls feel, and movement between the pictures.</li>" +
             "".join(f"<li>{e(r['role'])}: {e(x)}</li>" for r in reviews for x in r["cant_tell"]) + "</ul>")
    h.append(f"<p class=q>{sum(len(r['dropped']) for r in reviews)} findings dropped because they named no picture the reviewer saw.{' Reviewers that failed: ' + e('; '.join(failed)) + '.' if failed else ''}</p>")
    with open(os.path.join(out, "review.html"), "w", encoding="utf-8") as f:
        f.write("\n".join(h) + "\n")


def save(out, cfg, reviews, failed):
    with open(os.path.join(out, "review.json"), "w", encoding="utf-8") as f:
        json.dump({"config": cfg, "reviews": reviews, "failed": failed}, f, indent=1, ensure_ascii=False)


def main(argv):
    if len(argv) != 2:
        sys.exit(__doc__)
    path, out = os.path.abspath(argv[0]), os.path.abspath(argv[1])
    base = os.path.dirname(path)
    with open(path, "rb") as f:
        cfg = tomllib.load(f)
    with open(os.path.join(HERE, "playtest_roles.toml"), "rb") as f:
        roles = tomllib.load(f)
    roles = {r: roles[r] for r in cfg.get("roles", roles)}
    cfg.setdefault("checker", cfg["reviewer"])
    game = os.path.join(base, cfg["game"])
    game = os.path.abspath(game)
    game_cfg = os.path.join(game, "gruesight.toml")
    if not os.path.isfile(game_cfg):
        game_cfg = os.path.join(game, "playtrace.toml")
    with open(game_cfg, "rb") as f:
        gc = tomllib.load(f)
    workdir = os.path.abspath(os.path.join(game, gc.get("workdir", ".")))
    rend = gc.get("renderer")
    rend = {"frames": rend} if isinstance(rend, list) else rend or {}
    if not rend.get("frames"):
        die("the game has no `[renderer] frames`, so there is nothing to look at")
    if os.path.exists(out):
        die(f"{out} exists; give a new folder")
    os.makedirs(out)
    gruesight = os.environ.get("GRUESIGHT", "gruesight")
    runs = {}
    for name, spec in zip(LETTERS, cfg["runs"]):
        spec["dir"] = os.path.abspath(os.path.join(base, spec["dir"]))
        p = subprocess.run([gruesight, "replay", spec["dir"], "--game", game, "--against-head"], capture_output=True, text=True)
        if p.returncode:
            die(f"{spec['dir']} does not replay as recorded, so its pictures would be wrong:\n{(p.stderr or p.stdout).strip()[-500:]}")
        runs[name] = Run(name, spec, workdir, gc["adapter"])
        print(f"run {name}: replay matches, {runs[name].end} ticks", flush=True)
    with open(os.path.join(out, "runs.md"), "w", encoding="utf-8") as f:
        f.write(situation(cfg, runs) + "\n\n" + story(runs) + "\n")
    pics = Pictures(out, workdir, rend["frames"])
    basic = {(r.name, t) for r in runs.values() for t in r.basic_moments()}
    reviews, failed = [], []
    with concurrent.futures.ThreadPoolExecutor(3) as pool:
        jobs = {role: pool.submit(review, role, spec, cfg, runs, pics, basic) for role, spec in roles.items()}
        for role, job in jobs.items():
            try:
                reviews.append(job.result())
                print(f"{role}: {len(reviews[-1]['findings'])} findings, {len(reviews[-1]['dropped'])} dropped", flush=True)
            except RuntimeError as ex:
                failed.append(f"{role} ({ex})")
                print(f"{role} failed: {ex}", file=sys.stderr, flush=True)
    fs = [f for r in reviews for f in r["findings"]]
    save(out, cfg, reviews, failed)  # already here, so a check that fails loses nothing

    def checked(f):
        try:
            return check(f, cfg, runs, pics)
        except RuntimeError as ex:
            return {"reason": f"the check failed: {ex}"}

    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        for f, c in zip(fs, pool.map(checked, fs)):
            f["check"] = c
    save(out, cfg, reviews, failed)
    groups = [[fs[i] for i in g] for g in merge(fs, cfg["reviewer"])] if fs else []
    report(out, cfg, runs, reviews, groups, failed, bool(rend.get("audio")))
    print(os.path.join(out, "review.html"))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
