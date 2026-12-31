# Development

```bash
cargo test
```

```bash
make lint   # cargo fmt --check && cargo clippy --all-targets -- -D warnings
```

The Rust tests need `python3` (which runs the mock adapter), `node` (for `sdk/js`), `luajit` (for `sdk/lua`), `cc` (for `sdk/c`), and `ffmpeg` (for `playtrace bundle`).

Helper script tests use Python 3's standard library `unittest` (no virtualenv required):

```bash
make test-scripts   # python3 -m unittest discover -s scripts -p 'test_*.py'
```

Adapter pin verification checks the recorded tree hashes in `adapters/` against upstream commits (needs network access, builds no game):

```bash
make test-pins      # builds release binary, then playtrace adapter check
```

On a pull request CI runs only the suites that the changed files can affect (`scripts/ci_scope.py` holds the rules); on `main` it runs everything.

`make test` runs all three suites in order and stops at the first failure: `make test-rust`, `make test-scripts`, and `make test-pins`.

## Environment variables & failpoints

- `PLAYTRACE_ADAPTER_STDERR=<path>` — appends adapter stderr to `<path>` (file, never a pipe) instead of inheriting stderr, keeping noisy adapter logs out of CLI output.
- `PLAYTRACE_FAILPOINT=<name>` — debug builds only (compiled out in release builds), used by fault-injection tests in `run_store`:
  - `after_append_before_commit` — aborts once call records are appended and before DB commit.
  - `commit_error` — fails the step commit before anything is written.
  - `commit_error_after_commit` — returns an error after the commit landed (lookup recovers from saved step).
  - `abort_after_commit` — aborts after the commit lands and before replying.
  - `close_error`, `close_failed_error`, `rebuild_error_after_close` — fail close or post-close directory rebuild.
  - `slow_before_fence`, `slow_after_fence` — sleep 6s on either side of the step deadline fence.
