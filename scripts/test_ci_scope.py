import unittest

from ci_scope import scope

FULL, NOTHING = ("all", "true", "true"), ("none", "false", "false")


class CiScopeTests(unittest.TestCase):
    def test_scope(self):
        cases = [
            (["docs/overview.md", ".claude/settings.json"], NOTHING),
            (["AGENTS.md", ".github/ISSUE_TEMPLATE/bug_report.yml", "judges/README.md", ".git-blame-ignore-revs"], NOTHING),
            (["rustfmt.toml"], ("all", "false", "false")),
            (["scripts/ci_scope.py", "scripts/test_agent_post_check.py"], ("none", "true", "false")),
            (["judges/playtest.py", "judges/test_playtest.py"], ("none", "true", "false")),
            (["README.md"], ("texts", "false", "false")),
            (["docs/reference.md"], ("texts", "false", "false")),
            (["adapters/mari0/adapter.toml"], ("texts", "false", "true")),
            (["docs/overview.md", "src/main.rs"], FULL),
            (["sdk/README.md"], FULL),  # README.md is a rule for the one at the top
            ([".github/workflows/ci.yml"], FULL),
            (["a-new-folder/x"], FULL),
            ([], FULL),
        ]
        for paths, want in cases:
            with self.subTest(paths=paths):
                self.assertEqual(tuple(scope(paths).values()), want)


if __name__ == "__main__":
    unittest.main()
