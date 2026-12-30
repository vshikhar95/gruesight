# The test suites, in the order a change should meet them. `make test` stops at the first failure.
#   test-rust    cargo test
#   test-python  the experiment layer's pytest suite, under the repo venv, one pytest-xdist worker per core (about 2 minutes on 10 cores; serial: uv run pytest -q)
#   test-relay   scripts/stage_c/test_relay.sh: the relay against the mock game with a stub player (builds the release binary first), JOBS cases at a time
#   test-pins    the recorded tree hash of every adapter in adapters/ (`playtrace adapter check`): about 10 seconds, needs the network, builds no game
#   test-quickstart  the README's quickstart experiment with its scripted player (not part of `make test`; CI runs it)
#   test-mlflow  the MLflow exporter's tests with MLflow installed (the optional `mlflow` dependency group; in `make test` those two are skipped)
#   langchain    builds .venv-langchain, the LangChain player's own environment (players/langchain/uv.lock); once, and again when that file changes
#   test-langchain  the LangChain player against a scripted model server (in `make test` these are skipped when its environment is not there)
#   mlflow-ui    the MLflow UI over $(PLAYTRACE_WORKSPACE)/mlflow.db on 127.0.0.1:$(MLFLOW_PORT), with everything that phones home switched off
#   lint         cargo fmt --check && cargo clippy --all-targets -- -D warnings (not part of `make test`)
#   venv         `uv sync`: creates .venv (Python 3.13 from .python-version, SQLite >= 3.51.3) with pytest from uv.lock (once, from a fresh clone). Override with `make UV="..." venv` if needed.
#   clean        removes target/. The tests leave read-only snapshot caches under target/tmp, which a plain `rm -rf` or `cargo clean` cannot delete, so they are made writable first.
UV ?= uv
VENV_PY := $(CURDIR)/.venv/bin/python

.PHONY: test test-rust test-python test-relay test-pins test-quickstart test-mlflow langchain test-langchain mlflow-ui lint venv clean

test:
	$(MAKE) test-rust && $(MAKE) test-python && $(MAKE) test-relay && $(MAKE) test-pins

test-rust:
	cargo test

test-python:
	$(UV) run pytest -q -n auto

JOBS ?= 4
test-relay:
	$(UV) sync
	cargo build --release -q
	PY=$(VENV_PY) JOBS=$(JOBS) scripts/stage_c/test_relay.sh

test-pins:
	cargo build --release -q
	target/release/playtrace adapter check

test-quickstart:
	$(UV) sync
	cargo build --release -q
	PY=$(VENV_PY) experiments/quickstart/quickstart.sh

test-mlflow:
	$(UV) run --group mlflow pytest -q scripts/test_mlflow_export.py

langchain:
	UV_PROJECT_ENVIRONMENT=$(CURDIR)/.venv-langchain $(UV) sync --locked --project players/langchain

test-langchain: langchain
	$(UV) run pytest -q -n auto players/langchain

MLFLOW_PORT ?= 5001   # macOS AirPlay listens on 5000
mlflow-ui:
	@test -n "$(PLAYTRACE_WORKSPACE)" || { echo "set PLAYTRACE_WORKSPACE" >&2; exit 2; }
	MLFLOW_DISABLE_TELEMETRY=true DO_NOT_TRACK=true MLFLOW_MODEL_CATALOG_URI= MLFLOW_SERVER_ENABLE_JOB_EXECUTION=false \
	  $(UV) run --group mlflow mlflow ui --backend-store-uri "sqlite:///$(abspath $(PLAYTRACE_WORKSPACE))/mlflow.db" --host 127.0.0.1 --port $(MLFLOW_PORT)

lint:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings

venv:
	$(UV) sync

clean:
	@if [ -d target/tmp ]; then chmod -R u+w target/tmp; fi
	cargo clean
