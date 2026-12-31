"""Drift guards: the Python layer's copies of what Rust and SQL define, compared with the sources (read the way test_python_constants_match_rust does)."""
import re
from pathlib import Path

import pytest

import experiment
from conftest import make_world
from exp_db import ExperimentError

REPO = Path(__file__).resolve().parents[2]
SETTINGS_RS = (REPO / "src" / "settings.rs").read_text()


# ---- the run settings a manifest may set (item 3a): the binary's own rules, `StoreCfg::check` ----

def test_the_manifests_setting_rules_are_the_binarys():
    check = SETTINGS_RS[SETTINGS_RS.index("fn check(&self, what: &str)"):]
    check = check[:check.index("Ok(())")]
    assert re.search(r'MAX_NOTE_LIMIT: u64 = (\d+)', SETTINGS_RS).group(1) == str(experiment.MAX_NOTE_LIMIT)
    assert re.search(r'budget_shown\s*\n?\s*&& !(\[[^\]]+\])\.contains', check).group(1).replace('"', "'") == str(list(experiment.BUDGET_SHOWN))
    # the keys the binary refuses at zero are the keys Python refuses below 1 (step_budget has its own check in `_load`)
    zero = set(re.findall(r'\("(\w+)", self\.\w+\)', check))
    zero.discard("goal"), zero.discard("lose")   # listed there for their grammar
    assert zero == {"tick_budget", "step_budget", "turn_cap", "note_limit", "step_deadline_secs", "rebuild_secs", "max_resumes", "history_steps"}
    assert zero - {"step_budget"} <= set(experiment.RUN_SETTINGS)
    assert "must be at least 1" in check
    assert re.search(r'told_placement\s*\n?\s*&& !(\[[^\]]+\])\.contains', check).group(1).replace('"', "'") == str(list(experiment.TOLD_PLACEMENT))
    # and every run setting the manifest can set is a key of the binary's [store] table
    store = SETTINGS_RS[SETTINGS_RS.index("pub struct StoreCfg"):]
    store = store[:store.index("\n}")]
    assert set(experiment.RUN_SETTINGS) | {"step_budget"} <= set(re.findall(r"pub (\w+):", store))


def world(tmp_path, top="", arm=""):
    m = make_world(tmp_path)
    m.write_text(m.read_text().replace("seed_order = 7\n", "seed_order = 7\n" + top, 1).replace('readers = 2\n[[arm]]', "readers = 2\n" + arm + "[[arm]]", 1))
    return m


@pytest.mark.parametrize("top,arm,why", [
    ('budget_shown = "sometimes"\n', "", "budget_shown"), ("", 'budget_shown = "always"\n', "budget_shown"),
    ("note_limit = 0\n", "", "note_limit"), ("", "note_limit = 4001\n", "note_limit"), ("note_limit = -5\n", "", "note_limit"),
    ("turn_cap = 0\n", "", "turn_cap"), ("max_resumes = 0\n", "", "max_resumes"), ("", "max_resumes = 0\n", "max_resumes"), ("history_steps = 0\n", "", "history_steps"), ("", 'told_placement = "never"\n', "told_placement"), ("", "step_deadline_secs = 0\n", "step_deadline_secs"), ("rebuild_secs = 0\n", "", "rebuild_secs"),
    ("", "turn_cap = 39\n", "below the step budget"),     # the fixture's budget is 40
    ("turn_cap = 10\n", "", "below the step budget"), ("", "step_budget = 50\nturn_cap = 49\n", "below the step budget"),
])
def test_a_manifest_the_binary_would_refuse_is_refused_when_it_loads(tmp_path, top, arm, why):
    with pytest.raises(ExperimentError, match=why):
        experiment.load(world(tmp_path, top, arm))


@pytest.mark.parametrize("top,arm", [
    ('budget_shown = "every_step"\nnote_limit = 4000\nturn_cap = 40\nstep_deadline_secs = 1\nrebuild_secs = 1\ncontinue_until_budget = true\nmax_resumes = 1\ntold_placement = "every_turn"\nwhy = true\nhistory_steps = 1\n', ""),
    ("", 'budget_shown = "hidden"\nnote_limit = 1\nturn_cap = 120\n'), ("turn_cap = 50\n", "turn_cap = 40\nstep_budget = 40\n"),   # an arm's cap wins over the top level's
])
def test_a_manifest_inside_the_binarys_limits_loads(tmp_path, top, arm):
    experiment.load(world(tmp_path, top, arm)).plan_rows()


def test_keys_nothing_reads_are_refused(tmp_path):
    """`route`, `progress_stop_room` and `recognition` were accepted and ignored: an accepted key that does nothing is worse than a refused one."""
    for top, arm in (("route = []\n", ""), ("progress_stop_room = 10\n", ""), ("", "recognition = true\n")):
        with pytest.raises(ExperimentError, match="unknown key"):
            experiment.load(world(tmp_path, top, arm))


# ---- the other sets the layers share ----
RUNS_RS = (REPO / "src" / "store" / "runs.rs").read_text()
COUNTS_RS = (REPO / "src" / "store" / "counts.rs").read_text()
SCHEMA_SQL = (REPO / "schema" / "workspace.sql").read_text()
STAGE = Path(__file__).resolve().parent
RELAY_SH = (STAGE / "relay.sh").read_text()


def sql_set(column):
    """The members of `column IN ('a', 'b', ...)` in the schema's CHECK."""
    return set(re.findall(r"'(\w+)'", re.findall(r"%s\s+IN\s*\(([^)]*)\)" % column, SCHEMA_SQL)[-1]))   # the last one: a later schema version may build the table again


def end_reasons_in_rust():
    return set(re.findall(r'EndReason::\w+ => "(\w+)",', RUNS_RS[RUNS_RS.index("pub fn as_str"):RUNS_RS.index("impl EndReason", RUNS_RS.index("pub fn as_str"))]))


def test_end_reasons_agree_between_rust_sql_and_python():
    rust = end_reasons_in_rust()
    assert rust == {"goal_reached", "lost", "tick_budget", "player_stuck", "step_budget", "quit", "closed_by_harness", "adapter_failed", "turn_cap"}
    assert rust == sql_set("end_reason"), "the enum and the schema's CHECK"
    # `from_str` knows the same names (the Rust unit test every_end_reason_satisfies_the_schemas_check proves the CHECK takes each)
    assert set(re.findall(r'"(\w+)" => EndReason::', RUNS_RS)) == rust
    # the trace file's own name for an adapter failure (`for_file`) is the only name that differs; Python reads both
    import cycle_status
    proto = (REPO / "src" / "protocol.rs").read_text()
    enum = proto[proto.index("pub enum EndReason"):]
    file_reasons = {re.sub(r"(?<!^)(?=[A-Z])", "_", v).lower() for v in re.findall(r"^\s+([A-Z]\w+),", enum[:enum.index("\n}")], re.M)}   # rename_all = "snake_case"
    assert file_reasons == (rust - {"adapter_failed"}) | {"adapter_error"}, "the run directory's run_end names"
    assert set(cycle_status.ADAPTER_ENDS) == {"adapter_failed", "adapter_error"} and "adapter_failed" in rust
    # every end reason Python names: cycle_status, exp_verify, exp_rehearsal (a quoted word compared with or assigned to `end_reason`, the ADAPTER_ENDS tuple, the cases of cycle_status's self-test)
    known = rust | {"adapter_error"}
    for name in ("cycle_status.py", "exp_verify.py", "exp_rehearsal.py"):
        used = set()
        for line in (STAGE / name).read_text().splitlines():
            used |= set(re.findall(r'end_reason["\)\s]*[=!]=?\s*"(\w+)"', line))
            if "end_reason=" in line:
                used |= set(re.findall(r'else "(\w+)"', line))
            if "ADAPTER_ENDS =" in line or "FULL_ENDS =" in line or "for er in (" in line:
                used |= set(re.findall(r'"(\w+)"', line))
        assert used and used <= known, (name, sorted(used - known))
    assert any("step_budget" in (STAGE / n).read_text() for n in ("exp_verify.py", "exp_rehearsal.py"))


def test_the_run_counts_keys_are_the_binarys():
    body = COUNTS_RS[COUNTS_RS.index("pub struct RunCounts"):]
    body = body[:body.index("}")]
    import exp_runstore
    assert tuple(re.findall(r"pub (\w+):", body)) == exp_runstore.COUNT_KEYS + exp_runstore.OPTIONAL_COUNT_KEYS + exp_runstore.RUN_END_KEYS + exp_runstore.DERIVED_COUNT_KEYS   # the later keys are optional: a binary pinned before them does not print them


def test_the_effective_setting_defaults_are_the_binarys():
    import exp_row
    assert int(re.search(r"DEFAULT_STEP_DEADLINE_SECS: u64 = (\d+)", SETTINGS_RS).group(1)) == exp_row.DEFAULT_STEP_DEADLINE_SECS
    assert int(re.search(r"DEFAULT_REBUILD_SECS: u64 = (\d+)", SETTINGS_RS).group(1)) == exp_row.DEFAULT_REBUILD_SECS


def test_ledger_statuses_are_the_ones_the_relay_can_write():
    import exp_ledger
    cs = (STAGE / "cycle_status.py").read_text()
    status_of = cs[cs.index("def status_of"):cs.index("def end_reason")]
    produced = set(re.findall(r'return "(\w+)"', status_of)) | set(re.findall(r'status = "(\w+)"', cs[cs.index("def row("):cs.index("def _test")]))
    produced |= set(re.findall(r'st\["status"\] = "(\w+)"', (STAGE / "relay_lib.py").read_text()))   # INVALID_leak
    assert produced == set(exp_ledger.STATUSES), sorted(produced ^ set(exp_ledger.STATUSES))
    named = set(re.findall(r"\b(INVALID_\w+|unknown_model)\b", RELAY_SH))   # the literals relay.sh tests or prints
    assert named and named <= set(exp_ledger.STATUSES), sorted(named - set(exp_ledger.STATUSES))


def test_the_note_failure_values_relay_sh_branches_on_exist():
    import note_method
    case = re.search(r"case \$nf in (.*?) esac", RELAY_SH).group(1)
    patterns = set(re.findall(r"\b([a-z_]+)\*\)", case)) | set(re.findall(r"\b([a-z_]+)\*\|", case))
    assert patterns == {"cost_over_ceiling", "cost_unknown", "launcher_failed", "model_mismatch"}
    assert patterns <= set(note_method.VERDICT_ORDER)
    assert set(note_method.NOTE_FAILURES) == {"none", "recap_failed", "no_note", "truncated", "cost_over_ceiling", "model_mismatch", "undeclared_call", "launcher_failed", "cost_unknown",
                                              "turn_cap", "notes_unstamped", "command_failed", "bad_output"}
    # every failure value the module assigns is one of them (a new literal that is not listed fails here)
    src = (STAGE / "note_method.py").read_text()
    body = src[src.index("def _run("):src.index("def _read_output")] + src[src.index("def _verdict"):src.index("# ----------------------------------------------------------------", src.index("def _verdict"))]
    assigned = set(re.findall(r'(?:failure|verdict)\s*=\s*"(\w+)"', body)) | set(re.findall(r'False, "(\w+)"', body))
    assert assigned <= set(note_method.NOTE_FAILURES), sorted(assigned - set(note_method.NOTE_FAILURES))


def test_the_store_table_keys_the_relay_writes_are_the_binarys(tmp_path):
    import relay_lib
    store = SETTINGS_RS[SETTINGS_RS.index("pub struct StoreCfg"):]
    rust_keys = set(re.findall(r"pub (\w+):", store[:store.index("\n}")]))
    m = world(tmp_path, "".join('%s\n' % l for l in ('budget_shown = "start"', "claims_told = true", "note_limit = 300", "turn_cap = 90", "step_deadline_secs = 100", "rebuild_secs = 200", "continue_until_budget = true", "max_resumes = 7", 'told_placement = "system"', "why = true", "history_steps = 3", 'goal = "won[by=me]"', 'goal_text = "Win"', 'lose = "fail"', "tick_budget = 50")))
    cfg, out = tmp_path / "arm.toml", tmp_path / "run.toml"
    cfg.write_text('preset = "read"\n')
    relay_lib.run(["runconfig", str(m), "1", str(cfg), str(out)])
    import tomllib
    written = set(tomllib.loads(out.read_text())["store"])
    not_in_manifests = {"sees"}  # what the player sees: only a run played with `playtrace play --run` can set it, and only the built-in player can show pictures
    assert written == rust_keys - not_in_manifests, "every other [store] key the binary has, the relay writes for a manifest that sets them all (and no other)"
    assert written == set(experiment.RUN_SETTINGS) | {"step_budget", "transport"}
    assert tomllib.loads(out.read_text())["store"]["transport"] in sql_set("transport")


def test_transports_and_budget_shown_values_agree():
    rust_transports = set(re.findall(r'"(\w+)"', re.search(r'transport[^\n]*\n\s*&& !(\[[^\]]+\])\.contains', SETTINGS_RS).group(1)))
    assert rust_transports == sql_set("transport") == {"mcp", "cli", "tool_loop", "none"}
    assert set(experiment.BUDGET_SHOWN) == sql_set("budget_shown")
    assert sql_set("step_grain") == {"call", "input"}
    import exp_rehearsal
    rehearsal = (STAGE / "exp_rehearsal.py").read_text()
    used = set(re.findall(r'transport="(\w+)"', rehearsal)) | set(re.findall(r'step_grain="(\w+)"', rehearsal))
    assert used <= sql_set("transport") | sql_set("step_grain") and used
