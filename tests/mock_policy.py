"""Mock autoplay policy for tests: mock_policy.py [flags] <input.json> <output.json>
Picks the first single button named in the goal, else alternates right / right+jump by tick parity.
Buttons mode (input has "buttons"): answers {"hold": {button: bool}} for the same choice (--const takes "a+b" or "none").
Flags: --invalid-every N (answers "fly" on every Nth call), --crash, --const ACTION,
--confidence JSON (adds that value as "confidence": a number, or anything else to test rejection),
--probabilities JSON (adds that value as "probabilities"; confidence is also set to 0.1 to prove the core overrides it),
--invalid-missing (with --invalid-every in buttons mode: drop a button key instead of adding the unknown key "fly"),
--usage JSON (adds that value as "usage"),
--record (append every input to policy-inputs.jsonl next to the input file)."""
import json, os, re, sys

args = sys.argv[1:]
inp, out = args[-2], args[-1]
flags = args[:-2]
if "--crash" in flags:
    print("mock policy crashing", file=sys.stderr)
    sys.exit(1)
d = json.load(open(inp))
if "--record" in flags:
    open(os.path.join(os.path.dirname(inp), "policy-inputs.jsonl"), "a").write(json.dumps(d) + "\n")
counter = os.path.join(os.path.dirname(inp), "mock-policy-calls")
n = int(open(counter).read()) + 1 if os.path.exists(counter) else 1
open(counter, "w").write(str(n))
if "buttons" in d:
    allowed = d["buttons"]
    named = next((b for b in allowed if re.search(r"\b%s\b" % b, d["goal"])), None)
    pick = [named] if named else [b for b in ("right", "jump")[: 1 + (d["tick"] // 15 % 2)] if b in allowed]
    if "--const" in flags:
        c = flags[flags.index("--const") + 1]
        pick = [] if c == "none" else c.split("+")
    hold = {b: b in pick for b in allowed}
    if "--invalid-every" in flags and n % int(flags[flags.index("--invalid-every") + 1]) == 0:
        if "--invalid-missing" in flags:
            hold.pop(allowed[0])
        else:
            hold["fly"] = True
    reply = {"hold": hold}
else:
    singles = [a for a in d["actions"] if a not in ("none", "keep") and "+" not in a]
    action = next((b for b in singles if re.search(r"\b%s\b" % b, d["goal"])), None)
    if action is None:
        action = "right" if d["tick"] // 15 % 2 == 0 else "right+jump"
    if "--const" in flags:
        action = flags[flags.index("--const") + 1]
    if "--invalid-every" in flags and n % int(flags[flags.index("--invalid-every") + 1]) == 0:
        action = "fly"
    reply = {"action": action}
if "--confidence" in flags:
    raw = flags[flags.index("--confidence") + 1]
    try:
        reply["confidence"] = json.loads(raw)
    except ValueError:
        reply["confidence"] = raw
if "--probabilities" in flags:
    reply["probabilities"] = json.loads(flags[flags.index("--probabilities") + 1])
    reply["confidence"] = 0.1
if "--usage" in flags:
    reply["usage"] = json.loads(flags[flags.index("--usage") + 1])
json.dump(reply, open(out, "w"))
