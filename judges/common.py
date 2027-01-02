"""Shared helpers for gruesight judge plugins (stdlib only).

Contract: `<plugin> <input-dir> <review-out-path>`; write one Review JSON, exit 0.
"""
import json
import os
import re
import sys

DEFECT_KEYS = ["description", "quote", "tick", "evidence_ref", "severity"]
STRENGTH_KEYS = ["description", "quote", "tick", "evidence_ref"]
ORDER = ["aspect", "rubric_version", "judge", "run", "range", "defects", "strengths", "score", "verdict", "summary"]
PROJECTION_CAP = 60_000


def read(path):
    with open(path, encoding="utf-8") as f:
        return f.read()


def load_context(indir):
    return json.loads(read(os.path.join(indir, "context.json")))


def build_prompt(indir):
    ctx = read(os.path.join(indir, "context.json"))
    proj = read(os.path.join(indir, "projection.md"))
    if len(proj) > PROJECTION_CAP:
        proj = proj[:PROJECTION_CAP] + f"\n\n[projection truncated at {PROJECTION_CAP} of {len(proj)} characters; the full file is projection.md in the input folder]\n"
    return (
        read(os.path.join(indir, "instructions.md"))
        + "\n\n---\n\n## Appendix: context.json\n\n```json\n" + ctx.strip() + "\n```\n\n"
        + "## Appendix: projection.md\n\n" + proj + "\n\n"
        + "Reply with only the JSON object.\n"
    )


def extract_review(text):
    """First balanced {...} that parses to a review-looking dict (aspect, defects or score key), else None."""
    dec = json.JSONDecoder()
    i = text.find("{")
    while i != -1:
        try:
            obj, _ = dec.raw_decode(text, i)
            if isinstance(obj, dict) and any(k in obj for k in ("aspect", "defects", "score")):
                return obj
        except ValueError:
            pass
        i = text.find("{", i + 1)
    return None


def fill_and_order(review, ctx, fallback_model):
    """Fill missing top-level fields from context.json (never overwrite), rebuild in schema order."""
    r = dict(review)
    for k in ("aspect", "rubric_version", "run", "range"):
        if k not in r and k in ctx:
            r[k] = ctx[k]
    j = r.get("judge") if isinstance(r.get("judge"), dict) else {}
    cj = ctx.get("judge") or {}
    j.setdefault("name", cj.get("name"))
    if not j.get("model"):
        j["model"] = os.environ.get("GRUESIGHT_JUDGE_MODEL") or cj.get("model") or fallback_model
    r["judge"] = j
    r.setdefault("defects", [])
    # Models paraphrase item fields: map summary/note/text to description, keep only schema keys.
    for key, allowed in (("defects", DEFECT_KEYS), ("strengths", STRENGTH_KEYS)):
        items = []
        for it in r.get(key) or []:
            if not isinstance(it, dict):
                continue
            it = dict(it)
            for alt in ("summary", "note", "text", "issue"):
                if "description" not in it and alt in it:
                    it["description"] = it.pop(alt)
            items.append({k: it[k] for k in allowed if k in it})
        if key in r:
            r[key] = items
    out = {k: r[k] for k in ORDER if k in r}
    out.update({k: v for k, v in r.items() if k not in out})
    return out


def finish(text, indir, out, fallback_model):
    """Extract, fill, write `out`; on failure dump raw text to `<out>.model.txt`, exit 1."""
    review = extract_review(text)
    if review is None:
        with open(out + ".model.txt", "w", encoding="utf-8") as f:
            f.write(text)
        die("no JSON review object with an \"aspect\" key in the model output (raw text in " + out + ".model.txt)")
    with open(out, "w", encoding="utf-8") as f:
        json.dump(fill_and_order(review, load_context(indir), fallback_model), f, indent=2, ensure_ascii=False)
        f.write("\n")


def unwrap_cli_json(stdout, kind, model):
    """`claude -p --output-format json` prints one JSON object: reply in `result`, price in `total_cost_usd`.
    Returns the reply text (stdout unchanged if it is not that shape) and, when env GRUESIGHT_COST_FILE is
    set, appends {kind, model, cost_usd} to that file. Cost is never recorded when the CLI did not report it."""
    try:
        o = json.loads(stdout)
    except ValueError:
        return stdout
    if not isinstance(o, dict) or not isinstance(o.get("result"), str):
        return stdout
    path, cost = os.environ.get("GRUESIGHT_COST_FILE"), o.get("total_cost_usd")
    if path and isinstance(cost, (int, float)):
        with open(path, "a", encoding="utf-8") as f:
            f.write(json.dumps({"kind": kind, "model": model, "cost_usd": cost}) + "\n")
    return o["result"]


def die(msg):
    print("judge: " + msg, file=sys.stderr)
    sys.exit(1)


def _self_test():
    want = {"aspect": "a", "score": 3, "defects": [], "summary": "x {y}"}
    body = json.dumps(want)
    assert extract_review("```json\n" + body + "\n```") == want
    assert extract_review(body) == want
    assert extract_review('Sure! {not json} here {"k": 1} then ' + body + " bye") == want
    assert extract_review('{"no": "aspect"}') is None
    got = fill_and_order(extract_review('{"defects":[{"summary":"d","quote":"q","severity":"minor","x":1}],"score":3,"summary":"s"}'),
                         {"aspect": "A", "rubric_version": "1", "run": "r", "range": [0, 9], "judge": {"name": "n"}}, "cli")
    assert got["defects"] == [{"description": "d", "quote": "q", "severity": "minor"}], got["defects"]
    assert extract_review("") is None
    ctx = {"aspect": "A", "rubric_version": "1", "run": "r", "range": [0, 9], "judge": {"name": "n", "model": None}}
    out = fill_and_order({"score": 2, "summary": "s", "aspect": "mine", "strengths": []}, ctx, "cli")
    assert list(out) == ["aspect", "rubric_version", "judge", "run", "range", "defects", "strengths", "score", "summary"], list(out)
    assert out["aspect"] == "mine" and out["range"] == [0, 9] and out["judge"]["name"] == "n"
    import tempfile
    with tempfile.TemporaryDirectory() as tmp:
        cf = os.path.join(tmp, "cost.jsonl")
        os.environ["GRUESIGHT_COST_FILE"] = cf
        assert unwrap_cli_json('{"result": "hi", "total_cost_usd": 0.5}', "judge", "m") == "hi"
        assert unwrap_cli_json("plain text", "judge", "m") == "plain text"
        assert json.loads(open(cf).read()) == {"kind": "judge", "model": "m", "cost_usd": 0.5}
    del os.environ["GRUESIGHT_COST_FILE"]
    print("ok")


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        _self_test()
    else:
        sys.exit("usage: common.py --self-test")
