#!/usr/bin/env python3
"""Judge plugin for OpenRouter: openrouter.py <input-dir> <out>. Needs PLAYTRACE_JUDGE_MODEL and OPENROUTER_API_KEY."""
import json
import os
import sys
import urllib.error
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import common

URL = "https://openrouter.ai/api/v1/chat/completions"


def main(argv):
    if len(argv) != 2:
        common.die("usage: openrouter.py <input-dir> <out>")
    indir, out = argv
    model = os.environ.get("PLAYTRACE_JUDGE_MODEL")
    key = os.environ.get("OPENROUTER_API_KEY")
    if not model:
        common.die("PLAYTRACE_JUDGE_MODEL is required (set `model` on the judge in playtrace.toml)")
    if not key:
        common.die("OPENROUTER_API_KEY is not set")
    body = {"model": model, "messages": [{"role": "user", "content": common.build_prompt(indir)}], "response_format": {"type": "json_object"}}
    req = urllib.request.Request(URL, json.dumps(body).encode(), {"Authorization": "Bearer " + key, "Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=900) as r:
            data = json.load(r)
        text = data["choices"][0]["message"]["content"] or ""
    except urllib.error.HTTPError as e:  # message built by hand: never echo request headers
        common.die(f"OpenRouter HTTP {e.code}: {e.read().decode(errors='replace')[:300].replace(key, '***')}")
    except Exception as e:
        common.die(f"OpenRouter request failed: {type(e).__name__}: {str(e).replace(key, '***')[:300]}")
    common.finish(text, indir, out, model)


if __name__ == "__main__":
    main(sys.argv[1:])
