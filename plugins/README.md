# gruesight autoplay plugins

Python 3 stdlib only. The core runs `cmd... <input.json> <output.json>` with cwd = the run dir and env
`GRUESIGHT_MODEL` (the configured model; may be unset). Exit 0 and write the output file, or exit 1 with a one-line stderr reason.
Models are never asked for reasoning, only the fields below.
Any output may also carry `"usage": {"model"?: "...", "input_tokens"?: n, "output_tokens"?: n, "cost_usd"?: x}` (what the server reported for the call); it is stored with the run's model turns.

| kind | input | output |
|---|---|---|
| policy (combos) | `tick, t_s, goal, summary, deltas[], observation{tick,text,ui}, actions[], last_action` | `{"action": "<one of actions>", "confidence"?: 0..1, "probabilities"?: {action: p}}` |
| policy (buttons, default) | `tick, t_s, goal, summary, deltas[], observation{tick,text,ui}, buttons[], held[]` | `{"hold": {button: bool, ...every allowed button}, "probabilities"?: {button: p_hold}, "confidence"?: 0..1}` |
| planner | `tick, t_s, trigger, goal, summary, observation, deltas[], recent_decisions[{tick,action}], hints[]` | `{"goal": "...", "summary": "<=120 words"}` |

## Plugins

- `ollama_policy.py`: in buttons mode the structured-output schema is an object with one required boolean per allowed button (writes `hold`, no probabilities; on error it writes `{}`, an invalid answer, and exits 1). In combos mode: one `/api/chat` call (default model `llama3.2`, temperature 0, `num_predict` 32, `keep_alive` 30m, structured output with `action` constrained to an enum of the allowed actions, 60 s timeout). On any error it writes `{"action":"keep"}` and exits 1.
- `ollama_planner.py`: same API (default model `qwen3-coder:30b`, temperature 0.2, `num_predict` 300, structured `goal` + `summary`, 180 s timeout). Exits 1 on error, no output.
- `cli_planner.py <claude|codex> [extra args...]`: same prompt via `claude -p --output-format text --tools ""` (tools disabled) or `codex exec --skip-git-repo-check --sandbox read-only -` on stdin; takes the first JSON object with a `goal` key from stdout. 300 s timeout.
- `systemone_policy.py` (buttons input): ONE request with a `{type:"noul", instructions}` question per allowed button keyed by the button name (any non-empty key is accepted by Laya, Ollama/Kev and OpenRouter pplx; no sanitizing), instructions "Should the player hold <button> for the next 0.25 s to progress toward the goal? Currently held: ...". Each answer's `noul` is p(yes) = `p_hold`; writes `{"hold": {b: p >= 0.5}, "probabilities": {b: p}}`, the core derives `confidence`. Missing, refusing or out-of-range answers exit 1. `--openrouter` sends the same body. Combos input (below) is chosen when the input has `actions`.
- `systemone_policy.py [--url URL] [--openrouter] [--timeout S]`: one call to a "System One" decision endpoint (`{model, state, questions:{action:{type:"choice", instructions, criteria}}}`, answer `answers.action.choice`). Model from `GRUESIGHT_MODEL`. URL: `--url`, else `SYSTEMONE_URL`, else `http://127.0.0.1:11434/v1/systemone` (Ollama); optional bearer `SYSTEMONE_API_KEY`. `--openrouter` uses `https://openrouter.ai/api/alpha/decisions` with bearer `OPENROUTER_API_KEY` from env and refuses any model id not ending in `:free`. Default timeout 30 s. A choice outside the allowed actions is written through so autoplay counts it invalid; `refusal`, a missing answer, `{"error"}`/`{"detail"}` replies and HTTP errors exit 1 with a short stderr message (never headers). `--self-test` runs against a local mock server.
  **Confidence mapping.** Vendors' `confidence` fields mean different things (Laya's is normalized entropy, not the chosen option's probability), so the plugin writes: `probabilities` = the response's map restricted to the allowed actions (renormalized only if keys were dropped), and `confidence` = `probabilities[choice]` when present, else `answer_confidence`, else `confidence`. It warns on stderr when probabilities do not sum to 1 +/- 0.05 or omit the choice (then it falls back). The core re-checks the vector and records `confidence == probabilities[action]`.
- `systemone_policy.py --nvidia`: the same for NVIDIA's hosted decision models (`https://integrate.api.nvidia.com/v1/decisions`, bearer `NVIDIA_API_KEY`), whose request and reply have their own shape. Combos input only.
- `fixed_goal.py "<goal>"`: a planner that always answers with that goal, for runs where only the policy should decide.
- `players.toml`: shared player configs, used as `--plugins plugins/players.toml` (see "Shared plugin files" in PROTOCOL.md). Relative script paths resolve against this file's directory.
- `common.py`: delta/observation rendering, JSON IO, JSON extraction, Ollama call, planner prompt. `python3 plugins/common.py --self-test`.

`OLLAMA_HOST` overrides `http://localhost:11434` (bare `host:port` accepted).

## gruesight.toml

```toml
[policies.ollama]
cmd = ["python3", "/path/to/gruesight/plugins/ollama_policy.py"]
model = "llama3.2"
[planners.claude]
cmd = ["python3", "/path/to/gruesight/plugins/cli_planner.py", "claude"]
[planners.ollama]
cmd = ["python3", "/path/to/gruesight/plugins/ollama_planner.py"]
model = "qwen3-coder:30b"
```

## Measured latencies (local Ollama, Apple Silicon, 2026-11-22)

- ollama_policy (llama3.2): 1.68 s first call (model load), then 0.24-0.27 s (mean of 5: 0.54 s; warm mean 0.26 s).
- ollama_planner (qwen3-coder:30b): 12.5 s first call (model load), 2.0 s warm.
- cli_planner (claude/codex): not measured.
