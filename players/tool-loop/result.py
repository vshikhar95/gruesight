"""Helper of run-child.sh (stdlib only): `result.py budget RUN`, `result.py count RUN`,
`result.py result RUN PROVIDER PLAY_RC SEGMENTS_BEFORE` (prints one Claude-shaped result JSON from the last NEW segment of RUN/play/config.json)."""
import json
import re
import sys


def segments(run):
    try:
        with open(run + "/play/config.json") as f:
            return json.load(f)["segments"]
    except Exception:
        return []


def budget(run):
    # The run's config copy; a run without a step_budget there (a fork inherits) gets a number no play can reach.
    try:
        with open(run + "/config.toml") as f:
            return int(re.search(r"^\s*step_budget\s*=\s*(\d+)", f.read(), re.M).group(1)) + 1
    except Exception:
        return 1000000


def result(run, provider, rc, before):
    segs = segments(run)
    seg = segs[-1] if len(segs) > before else None
    if seg is None:
        return {"type": "result", "subtype": "error_during_execution", "total_cost_usd": None, "num_turns": 0, "stop_reason": None, "is_error": True}
    t, stop = seg.get("totals") or {}, seg.get("stop_reason") or ""
    sub = "error_max_turns" if stop == "max_turns" else "error_during_execution" if stop.startswith("error") or rc != 0 else "success"
    cost = 0 if provider == "local" else t.get("cost_usd") if t.get("cost_unknown_requests") == 0 else None
    out = {"type": "result", "subtype": sub, "total_cost_usd": cost, "num_turns": t.get("requests"), "stop_reason": stop, "data_policy": seg.get("data_policy"), "is_error": sub == "error_during_execution"}
    model = seg.get("model_reported") or seg.get("model_used")
    if model:
        out["modelUsage"] = {model: {"inputTokens": t.get("input_tokens"), "outputTokens": t.get("output_tokens")}}
    return out


if __name__ == "__main__":
    cmd, run = sys.argv[1], sys.argv[2]
    if cmd == "budget":
        print(budget(run))
    elif cmd == "count":
        print(len(segments(run)))
    else:
        print(json.dumps(result(run, sys.argv[3], int(sys.argv[4]), int(sys.argv[5]))))
