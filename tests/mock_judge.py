"""Mock gruesight judge for tests: mock_judge.py [flags] <input-dir> <out>
Flags: --score N|not_assessable, --invalid, --score-first, --crash."""
import json, os, re, sys

args = sys.argv[1:]
inp, out = args[-2], args[-1]
flags = args[:-2]
if "--crash" in flags:
    print("mock judge crashing", file=sys.stderr)
    sys.exit(3)
score = 3
if "--score" in flags:
    v = flags[flags.index("--score") + 1]
    score = v if v == "not_assessable" else int(v)
idx = int(os.environ.get("GRUESIGHT_REVIEW_INDEX", "0"))
if isinstance(score, int) and idx % 2 == 1:
    score = min(5, score + 1)

ctx = json.load(open(os.path.join(inp, "context.json")))
lines = [l.rstrip("\n") for l in open(os.path.join(inp, "projection.md")) if l.strip()]
quote = next((l for l in lines if l.startswith(">")), None) or next((l for l in lines if l.startswith("#")), lines[0])
m = re.search(r"tick[s]? (\d+)", quote)
defect = {"description": "mock defect", "severity": "minor"}
if "--invalid" not in flags:
    defect["quote"] = quote
    if m:
        defect["tick"] = int(m.group(1))
review = {
    "aspect": ctx["aspect"], "rubric_version": ctx["rubric_version"], "judge": ctx["judge"], "run": ctx["run"],
    "range": ctx["range"], "defects": [defect], "strengths": [], "score": score,
    "verdict": "mock verdict", "summary": f"mock review {idx}",
}
if "--score-first" in flags:
    review = {"score": score, **{k: v for k, v in review.items() if k != "score"}}
open(out, "w").write(json.dumps(review, indent=1))
