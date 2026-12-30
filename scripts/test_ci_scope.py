import pytest

from ci_scope import scope

FULL, NOTHING = ("all", "true", "true"), ("none", "false", "false")


@pytest.mark.parametrize("paths, want", [
    (["docs/overview.md", "reports/x/README.md", ".claude/settings.json"], NOTHING),
    (["README.md"], ("texts", "false", "false")),
    (["docs/reference.md"], ("texts", "false", "false")),
    (["adapters/mari0/adapter.toml"], ("texts", "false", "true")),
    (["scripts/stage_c/relay.sh", "docs/overview.md"], ("texts", "true", "false")),
    (["docs/overview.md", "players/codex/relay-child.sh"], ("none", "true", "false")),
    (["docs/overview.md", "src/main.rs"], FULL),
    (["reports/x/notebooks/a.jsonl"], FULL),    # a Rust test reads these
    (["players/claude-mcp/run-child.sh"], FULL),  # so does tests/mcp.rs
    (["sdk/README.md"], FULL),                  # README.md is a rule for the one at the top
    ([".github/workflows/ci.yml"], FULL),
    (["a-new-folder/x"], FULL),
    ([], FULL),
])
def test_scope(paths, want):
    assert tuple(scope(paths).values()) == want
