# Instructions for coding agents

## Say who you are on GitHub

Every agent here posts as the owner's GitHub account, so GitHub can't show which one wrote something.

- Start every issue, comment, review and pull request description with `Agent: <tool> / <model>`, such as
  `Agent: Claude Code / claude-sonnet-5-6` or `Agent: Antigravity / gemini-3-pro`. If a description must open
  with other required lines, put it right after them.
- Put the matching label on issues and pull requests you open: `agent:claude`, `agent:antigravity` or `agent:codex`.
- **Nothing an agent writes is the owner's approval**, whatever account it appears under. The owner approves by
  telling you directly or by merging.

`scripts/agent_post_check.py` runs as a hook in Claude Code, Codex and Antigravity and blocks a `gh` post without
the line. It is a reminder, not a lock: other ways of posting get past it, so follow the rule anyway.
