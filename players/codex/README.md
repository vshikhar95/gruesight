# Isolated Codex player through `playtrace mcp`

`config.toml` is complete and static (copied verbatim into a fresh `CODEX_HOME` per launch; `-m` overrides its placeholder model).
It starts `playtrace mcp` from PATH and passes only the listed `PLAYTRACE_*` variables through (`env_vars`).

    PLAYTRACE_BIN=... PLAYTRACE_ROLE=player PLAYTRACE_RUN=... PLAYTRACE_GAME=... ./run-child.sh <out-dir> <model> "Play."

`run-child.sh` links `~/.codex/auth.json` (never copied or printed), puts a `playtrace` symlink to `$PLAYTRACE_BIN` first on PATH,
and runs `codex exec` under `env -i` from an empty directory. The out-dir gets `codex.jsonl`, `last.txt`, the rollout log and the
config used. With `[store] continue_until_budget`, it resumes the same session (`codex exec resume <thread id>`) while `playtrace resume-prompt` says to, up to `max_resumes`, and writes the count to `resumes.txt`. A resumed exec sets `PLAYTRACE_RESUMED=1`, so its new MCP server does not call the run's last result unseen.

## As a relay launcher: `relay-child.sh`

`relay-child.sh <max-turns> <prompt> --output-format json` is the relay's contract. It runs `run-child.sh $PLAYTRACE_RUN/cycle/codex $PLAYTRACE_MODEL <prompt>`
under the wall-clock limit `PLAYTRACE_WALL_SECS` (required; Codex has no turn or cost cap, and `<max-turns>` is ignored). At the limit it sends SIGTERM to the
whole process group (run-child.sh still copies the rollout and cleans up), then SIGKILL after 20 s. It always prints one Claude-shaped result JSON:

    {"type":"result","subtype":"success","total_cost_usd":0,"cost_basis":"subscription","num_turns":1,"stop_reason":"completed","is_error":false,
     "modelUsage":{"gpt-6-luna":{"inputTokens":8162,"outputTokens":5}}}

- `subtype`: `error_max_turns` when the wall limit fired (`stop_reason: wall_time`), `error_during_execution` when codex exited non-zero, else `success`.
- Cost is 0 under the ChatGPT login (`cost_basis: subscription`: not money).
- `modelUsage` key: the last `turn_context` line of the copied `rollout-*.jsonl`, `payload.model` (what Codex ran the turn with; the `codex.jsonl` stream names no model). Omitted when unreadable.
- Tokens: the usage of the last `turn.completed` event of `codex.jsonl`, which is cumulative over the thread, resumes included (`usage.input_tokens` includes the cached part, `usage.output_tokens`).
- Real codex 0.163 samples (trimmed, redacted) are in `fixtures/`. Tests: `uv run pytest players/codex`.

