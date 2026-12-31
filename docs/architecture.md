# Architecture

This document describes how `playtrace` works today: its module layout, core invariants, storage model, and test suites. For CLI usage see [reference.md](reference.md); for the wire protocol see [PROTOCOL.md](../PROTOCOL.md); for running tests see [development.md](development.md).

## High-level model

`playtrace` sits between a **player** (a human, an LLM tool loop, Claude Code / Codex over MCP, or a script) and a **game adapter** (a child process speaking line-delimited JSON over stdio):

```text
  Player / Experiment Runner / Coding Agent
                     │  CLI / MCP / tool-loop
                     ▼
               playtrace (Rust)
    ├── run engine + replay + fork + lint
    ├── per-run daemon + step deadline watch
    └── workspace SQLite store (playtrace.db)
                     │  stdio JSON-lines (PROTOCOL.md)
                     ▼
              Game Adapter (C / Lua / JS)
```

The game advances only when `playtrace` sends `step(buttons, frames)`. Time is frozen while the player thinks.

## Core invariants

1. **Deterministic, verifiable replay.** Every committed step records its exact inputs (`inputs.jsonl`), events (`trace.jsonl`), and a `state_hash` at the step's final tick (`hashes.jsonl`). `playtrace replay` spawns a fresh adapter, replays the inputs, and verifies every state hash and per-tick event multiset. `playtrace lint --stress` runs a 3-process fuzzer (plain vs. randomly split steps vs. `perceive`/`layout` before every step) and diffs `state_dump` on divergence.
2. **Single workspace database (`playtrace.db`), outside git.** `PLAYTRACE_WORKSPACE/playtrace.db` (or `<runs_dir>/playtrace.db` when unset) is the source of truth. Run directories (`inputs.jsonl`, `trace.jsonl`, `hashes.jsonl`, `wall.jsonl`) are projections rebuilt from SQLite on acquire and after any uncommitted failure.
   - Schema is defined in [schema/workspace.sql](../schema/workspace.sql) (currently **v3**), guarded by `PRAGMA application_id = "PTRW"`, `MIN_SQLITE = 3.51.3` (WAL safety floor), synced-folder / network-FS refusals, `STRICT` tables, and immutability triggers on closed runs and sealed experiments.
   - Migrations never run implicitly on open; `playtrace workspace migrate` writes a backup (`playtrace.v<N>.db`) before migrating in one transaction.
3. **One engine holder per run.** `Run::acquire` takes an exclusive advisory lock (`<workspace>/locks/<run_id>.lock`), rebuilds the run directory from SQLite, and replays into a live adapter. Uncommitted pending records on `finish`/`drop` are treated as bugs unless explicitly discarded (`discard_pending`).
4. **Crash-safe step commits & scoped MCP retry safety.** `Run::commit_call` commits an entire player call as one atomic step row before showing the observation. Daemon retries with the same `prior_seq` and normalised action look up and return the already-committed step rather than re-running it, and the MCP connector (`src/connector.rs`, `src/mcp.rs`) returns cached receipts marked `unseen` (after reconnect/resume or `notifications/cancelled`), using nested timeout budgets (`step_deadline < connector_wait < client_tool_timeout`). *Limitation:* if an MCP client silently drops a delivered reply without cancelling or reconnecting, repeating the action executes a new step because the connector has already advanced its head.
5. **Hermetic commit pinning (`src/pin.rs`, `src/overlay.rs`).** Runs record the game's git commit and adapter overlay hash, refusing dirty working trees by default. `playtrace adapter fetch` pins upstream commits and tree hashes from `adapters/<game>/adapter.toml`.
6. **Mechanism vs. policy.** Per-run knobs (`goal`, `lose`, `tick_budget`, `step_budget`, `memory.*`, `facts`, `history_steps`) are passed via CLI flags or `config.toml`, enforced by `playtrace`, and recorded immutably in the run header and database.

## Boundaries

- **Tool vs. Lab (single run vs. many runs):** `playtrace` owns single-run mechanism and enforcement (protocol, stepping, replay, fork, lint, optional per-run `--notebook` scratchpad, and future pluggable controllers). Multi-run study designs, preregistrations, training scripts, and published results belong in a separate experiments repo (see #22). External experiment runners talk to `playtrace` through its CLI and `--json` outputs (`config check`, `run-counts`, `version`, `export`) rather than reading Rust sources or internal modules.
- **Storage & artifacts:** One `playtrace.db` per workspace, always outside git (`PLAYTRACE_WORKSPACE`). Trained weights and large datasets live on Hugging Face or GitHub Releases pinned by hash, never in git.

## Codebase layout

### Rust binary (`src/`)
| Area | Key modules | Responsibility |
|---|---|---|
| **CLI & protocol** | `main.rs`, `protocol.rs`, `command.rs`, `until.rs`, `player_text.rs`, `prompt.rs` | Subcommands, wire & trace schemas (`playtrace schema` regenerates `schema/`), action parsing, stop conditions (`wait-until`, `stop-if`, `goal`, `lose`). |
| **Adapter & replay engine** | `adapter.rs`, `run.rs`, `run_store.rs`, `fork.rs`, `pin.rs`, `overlay.rs`, `config.rs` | Child process management (process groups, reaping, stderr file redirection), stepping, replay verification, `fork --at N`, commit pinning, run-to-DB lifecycle (`ProjectionState`). |
| **Determinism & QA** | `lint.rs`, `stress.rs`, `dump.rs`, `check.rs`, `project.rs`, `provenance.rs`, `score.rs` | Protocol linting, 3-process split-invariance fuzzer, `state_dump` diffing, trace checks, gameplay/screenplay/timeline projections. |
| **Workspace store** | `store/{mod,commit,runs,counts,export,import,lock,notes,turns}.rs`, `workspace.rs`, `import.rs` | SQLite opener/migrator, atomic step commits, run/notebook/turn rows, projection export, per-run file locks, legacy run import. |
| **Daemon & players** | `daemon/{mod,server,client,ops,start}.rs`, `deadline.rs`, `connector.rs`, `mcp.rs`, `play.rs`, `llm.rs`, `player.rs`, `autoplay.rs`, `remind.rs`, `turns.rs`, `agent.rs`, `perfetto.rs` | Per-run Unix-socket daemon, step deadline fence, MCP stdio server, built-in LLM tool loop (`rig-core`), fixed-cadence `autoplay` policy/planner loop, Stop-hook reminders, transcript/OTLP ingestion. |
| **Settings & memory** | `settings.rs`, `facts.rs`, `experience.rs`, `notebook.rs`, `recap.rs`, `lexicon.rs`, `leakcheck.rs`, `imitation.rs` | Run config resolution & path confinement, fact channels (`told`, `experience`), optional cross-run notebook, imitation-pair export. |
| **Viewer & HTML output** | `view.rs`, `api/*`, `ui/view.{html,css,js}`, `render.rs`, `bundle.rs`, `judge.rs` | Self-contained static HTML viewer (`playtrace view`), frame rendering, rubric judging, bundle export. |

### Supporting directories
- **`sdk/`** — Adapter kits for JavaScript (`sdk/js/`, `playtrace init-js --example`), Lua/LÖVE (`sdk/lua/`), and C99 (`sdk/c/playtrace.h`).
- **`adapters/`** — Reference adapters (`sdlpop`, `mari0`, `hawkthorne`, `nxengine`, `brogue`); game source/assets are never committed here.
- **`players/`** — Isolated player launchers (`claude-mcp`, `codex`, `langchain`) that restrict external coding agents to game tools only.
- **`judges/`** — Multi-role visual playtest reviewer (`judges/playtest.py`, see [judges/README.md](../judges/README.md)) that replays runs, renders real frames, and verifies findings against full logs.
- **`scripts/stage_c/`** — Experiment runner (manifest loading, freezing, rehearsal, relay orchestration, sealing, statistical gates).
- **`schema/`** — Generated JSON Schemas (`playtrace schema`) and `workspace.sql`.
- **`skills/` & `.claude-plugin/`** — Claude Code / Codex adapter-authoring plugin (`/playtrace:adapter`, `/playtrace:validate`, `/playtrace:refine`).

## Testing & verification

- `cargo test` — Rust unit tests + integration suites (`tests/`), including SQLite failpoints (`tests/store_wiring.rs`), daemon tests (`tests/daemon.rs`), MCP cancellation (`tests/mcp.rs`), determinism fuzzing (`tests/lint.rs`), and schema freshness (`tests/cli.rs::committed_schema_is_current`).
- `cargo clippy --all-targets -- -D warnings` — Lint check (`make lint`).
- `make test-python` — Python suite (`uv run pytest -q -n auto`).
- `make test-relay` — End-to-end experiment relay against the mock game with a stub player.
- `scripts/ci_scope.py` — PR CI scoping rules; `main` runs all suites.
