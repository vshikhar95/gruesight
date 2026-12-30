# Development

```bash
cargo test
```

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings   # both via `make lint` (not part of `make test`)
```

The tests need `python3`, which runs the mock adapter.

Python tests (uv with Python 3.13 from `.python-version`, SQLite >= 3.51.3; `/usr/bin/python3` is too old):

```bash
make venv          # once: `uv sync` creates .venv (git-ignored) from pyproject.toml and uv.lock; override with `make UV="..." venv` if needed
make test-python   # uv run pytest -q -n auto (ad hoc, serial: uv run pytest path/to/test.py)
```

`relay.sh` uses `.venv/bin/python` when it exists (the start gate runs pytest, so `PY` needs it); set `PY` to use another interpreter.

The relay test plays a whole experiment on the mock game with a stub player (no model, no network): gate, start, fork, play through MCP, note method, ledger row, finish, seal, plus the plumbing cases (`scripts/stage_c/plumbing_run.sh` derives and runs the twin of a real manifest). It builds the binary if it is missing and uses `PY` as above. `ONLY="1 3"` runs just those cases and says the run was partial; `JOBS=4` runs four cases at a time, which `make test-relay` does.

```bash
make test-relay    # builds the release binary, then scripts/stage_c/test_relay.sh
```

`make test-quickstart` runs the quickstart experiment, and CI does too. On a pull request CI runs only the suites that the changed files can affect (`scripts/ci_scope.py` holds the rules); on main it runs everything.

`make test` runs everything, in this order and stopping at the first failure: `cargo test` (`make test-rust`), the Python suite (`make test-python`, about 2 minutes in parallel on 10 cores) and the relay test (`make test-relay`).

## Environment variables & failpoints

- `PLAYTRACE_ADAPTER_STDERR=<path>` — appends adapter stderr to `<path>` (file, never a pipe) instead of inheriting stderr, keeping noisy adapter logs out of CLI output.
- `PLAYTRACE_FAILPOINT=<name>` — debug builds only (compiled out in release builds), used by fault-injection tests in `run_store`:
  - `after_append_before_commit` — aborts once call records are appended and before DB commit.
  - `commit_error` — fails the step commit before anything is written.
  - `commit_error_after_commit` — returns an error after the commit landed (lookup recovers from saved step).
  - `abort_after_commit` — aborts after the commit lands and before replying.
  - `close_error`, `close_failed_error`, `rebuild_error_after_close` — fail close or post-close directory rebuild.
  - `slow_before_fence`, `slow_after_fence` — sleep 6s on either side of the step deadline fence.
