#!/usr/bin/env python3
"""Ground-truth checks of the Stage C integrity guard (stdlib only). usage: python3 -I scripts/legacy/test_guard.py"""
import json, os, subprocess, sys, tempfile
HERE = os.path.dirname(os.path.abspath(__file__))
STAGE_C = os.path.join(HERE, "..", "stage_c")   # cycle_status.py and analyze.py are current code that this folder still uses
subprocess.run([sys.executable, "-I", os.path.join(STAGE_C, "cycle_status.py"), "--test"], check=True)

# analyze: only status == ok (or a pre-guard row without one) is analyzed; the table's n and reached drop the rest too
sys.path.insert(0, STAGE_C)
import analyze
rows = [{"arm": "N", "status": s, "max_hold": h, "target_reached": True} for s, h in
        [("ok", 5), ("INVALID_model", 99), ("unknown_model", 98), ("INVALID_replay", 97), ("no_agent_log", 96)]] + [{"arm": "N", "max_hold": 7}]
assert analyze.vals(rows, "N", "max_hold") == [5.0, 7.0], analyze.vals(rows, "N", "max_hold")
tmp = tempfile.mkdtemp(); p = os.path.join(tmp, "c.json"); json.dump(rows, open(p, "w"))
r = subprocess.run([sys.executable, "-I", os.path.join(STAGE_C, "analyze.py"), p, "--md", "max_hold"], capture_output=True, text=True, check=True)
assert "| N | 2 | 1/2 |" in r.stdout and "dropped 4 of 6" in r.stderr, (r.stdout, r.stderr)

# driver: a ledger row without a cost, or a truncated ledger line, stops the driver before any cycle (the cap would be unchecked)
for name, ledger in [("null cost", '{"run": "r", "cost": null, "status": "ok"}\n'), ("truncated", '{"run": "r", "cost": 0.1, "sta')]:
    lp = os.path.join(tmp, "ledger.jsonl"); open(lp, "w").write(ledger)
    open(os.path.join(tmp, "bases"), "w").write("")
    for drv in ("driver.sh", "driver2.sh"):
        r = subprocess.run(["bash", os.path.join(HERE, drv), os.path.join(tmp, "bases"), lp, "100", "N:0"], capture_output=True, text=True)
        assert r.returncode == 1 and "STOP: cannot total the ledger" in r.stderr, (name, drv, r.returncode, r.stderr)
lp = os.path.join(tmp, "ledger.jsonl"); open(lp, "w").write('{"run": "r", "cost": 200.0, "status": "ok"}\n')
r = subprocess.run(["bash", os.path.join(HERE, "driver.sh"), os.path.join(tmp, "bases"), lp, "100", "N:0"], capture_output=True, text=True)
assert r.returncode == 0 and "STOP: total 200.0 >= cap 100" in r.stdout, (r.returncode, r.stdout, r.stderr)
print("test_guard: ok")
