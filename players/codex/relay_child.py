"""Helper of relay-child.sh (stdlib only): run players/codex/run-child.sh under a wall-clock limit and print ONE Claude-shaped result JSON.
Model: the last `turn_context` line of the copied rollout-*.jsonl (payload.model, what Codex ran the turn with). Tokens: the usage of the last `turn.completed` in codex.jsonl (it is cumulative over a thread, resumes included)."""
import glob
import json
import os
import signal
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
GRACE_SECS = 20  # after SIGTERM, run-child.sh still copies the rollout and cleans up; then the group is killed


def lines(path):
    try:
        with open(path) as f:
            for line in f:
                try:
                    yield json.loads(line)
                except ValueError:
                    pass
    except OSError:
        return


def reported_model(out):
    model = None
    for f in sorted(glob.glob(out + "/rollout-*.jsonl")):
        for d in lines(f):
            if d.get("type") == "turn_context" and (d.get("payload") or {}).get("model"):
                model = d["payload"]["model"]
    return model


def tokens(out):
    done = [d.get("usage") or {} for d in lines(out + "/codex.jsonl") if d.get("type") == "turn.completed"]
    last = done[-1] if done else {}
    return len(done), last.get("input_tokens", 0), last.get("output_tokens", 0)


def result(out, rc, timed_out):
    turns, tin, tout = tokens(out)
    sub = "error_max_turns" if timed_out else "error_during_execution" if rc != 0 else "success"
    res = {"type": "result", "subtype": sub, "total_cost_usd": 0, "cost_basis": "subscription", "num_turns": turns,
           "stop_reason": "wall_time" if timed_out else "codex_exit_%d" % rc if rc else "completed", "is_error": sub == "error_during_execution"}
    model = reported_model(out)
    if model:
        res["modelUsage"] = {model: {"inputTokens": tin, "outputTokens": tout}}
    return res


def run(prompt, env=os.environ):
    out = env["PLAYTRACE_RUN"] + "/cycle/codex"
    wall = int(env["PLAYTRACE_WALL_SECS"])
    p = subprocess.Popen(["bash", HERE + "/run-child.sh", out, env["PLAYTRACE_MODEL"], prompt], stdout=sys.stderr, start_new_session=True)
    timed_out = False
    try:
        rc = p.wait(timeout=wall)
    except subprocess.TimeoutExpired:
        timed_out = True
        os.killpg(p.pid, signal.SIGTERM)
        try:
            rc = p.wait(timeout=GRACE_SECS)
        except subprocess.TimeoutExpired:
            rc = -9
        try:
            os.killpg(p.pid, signal.SIGKILL)  # anything of the group still alive
        except ProcessLookupError:
            pass
    return result(out, rc, timed_out)


if __name__ == "__main__":
    try:
        res = run(sys.argv[1])
    except Exception as e:  # always one JSON line
        print("relay-child: %s" % e, file=sys.stderr)
        res = {"type": "result", "subtype": "error_during_execution", "total_cost_usd": 0, "cost_basis": "subscription", "num_turns": 0, "stop_reason": "relay_child_error", "is_error": True}
    print(json.dumps(res))
