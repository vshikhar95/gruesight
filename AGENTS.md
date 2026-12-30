# AGENTS.md

Read `docs/architecture.md` for the codebase map, core invariants, and boundaries, and `docs/development.md` for tests.

## Code & docs
- **Code over comments:** Prefer self-documenting types/names, named tests for behavioral invariants, and living `docs/` for dev knobs. Keep `clap`/`schemars` docs, `// SAFETY:`, and load-bearing deadlock/race notes.
- **Living docs only:** Relocate live contract info into `docs/reference.md`, `PROTOCOL.md`, or `docs/architecture.md` instead of keeping stale drafts for links. Put future plans in GitHub Issues.
- **Pinned trees:** Do not casually edit `adapters/` or `sdk/` during cleanup passes (changes pinned tree hashes).

## GitHub
- Start every issue, comment, review, and PR body with `Agent: <tool> / <model>` (checked by `scripts/agent_post_check.py`), and label opened issues/PRs with `agent:claude`, `agent:antigravity`, or `agent:codex`.
- **Approval:** Nothing an agent writes is owner approval (agents post as the owner's account). Never auto-merge PRs or change repository settings without asking first.
- Check open Issues before starting non-trivial work; update an existing Issue rather than opening a duplicate, and link PRs to their Issue (`Closes #N` / `Refs #N`). Small typo or hotfix PRs don't need an Issue.
