# playtrace

A game-agnostic, text-first play harness. An agent plays a game as text through a per-game **adapter**, every run is recorded as a replayable trace, and replay verifies the run by checking state hashes.

- [docs/overview.md](docs/overview.md) explains how it works on one page, with two diagrams.
- `PROTOCOL.md` documents the adapter contract, `playtrace.toml` and the run directory format.
- `schema/` holds the JSON Schema adapters implement. `src/protocol.rs` generates it.
- `sdk/` contains the JavaScript, Lua and C adapter kits. The editable JavaScript starter can be installed from the binary.

**Is text good enough?** In one test it did better than screenshots. The same model had 10 steps to walk to an item or staircase in plain view in the turn-based game Brogue. It got there in 83 of 98 starts (85%) with playtrace's text and in 47 of 98 (48%) with the game's own screen, and used over 40% fewer tokens with the text. Our text also gives positions and walking distances, which a player with a screenshot has to work out. This was one model, one kind of short task and a game drawn on a grid of characters, which suits text. It says nothing about exploring, fighting or finishing a game. [The report](reports/brogue-text-vs-screenshot-2026-12-29/README.md) has the method and all the limits.

## Quickstart

You need Rust 1.97.1 or newer, [uv](https://docs.astral.sh/uv/) and git, on macOS or Linux.

```bash
cargo build --release
make venv
```

`target/release/playtrace doctor` lists what your machine has and lacks for each part (experiments, AI players, each game) and how to fix it. It changes nothing.

**1. A whole experiment on the mock game.** No model, key or cost, and about 15 seconds:

```bash
experiments/quickstart/quickstart.sh --out /tmp/playtrace-quickstart
```

It asks whether notes from an earlier run help, in three short runs: one player without notes, one that writes notes, and one that starts with those notes. The script makes a **checkpoint** (the run every player starts from) and a **manifest** (the plan, `experiment.toml`). The **relay** then plays each run, replays it to check it, and records it in the **ledger**. At the end the experiment is **sealed**, which means complete and locked:

```text
run  arm    role    status   steps ticks deaths notes read
  1  notes  writer  ok           6    30      0          0
  2  notes  reader  ok           6    30      0          2
  3  none   reader  ok           6    30      0          0
experiment: complete
```

The last lines name the results page, which you can open in a browser. The player here is a script with fixed moves, so the numbers mean nothing yet. To let a model play the same plan (into a new folder), use an [Ollama](https://ollama.com) model that can call tools, or a free OpenRouter model with your `OPENROUTER_API_KEY` set:

```bash
experiments/quickstart/quickstart.sh --player local:qwen3-coder:30b
experiments/quickstart/quickstart.sh --player openrouter:nvidia/nemotron-3.5-lightning:free
```

If the writing model leaves fewer than two notes, the relay plays that run once more, so you may see four rows.

**2. A real game.** SDLPoP is an open-source port of Prince of Persia. It needs a C compiler, `pkg-config`, SDL2 and SDL2_image (`brew install pkg-config sdl2 sdl2_image`, or the Ubuntu packages in [adapters/README.md](adapters/README.md)).

```bash
target/release/playtrace adapter fetch sdlpop       # clones the game at a fixed commit into games/sdlpop, adds our adapter, builds it
target/release/playtrace lint games/sdlpop          # checks the adapter and replays its known-good moves
target/release/playtrace new games/sdlpop --seed 1  # prints `run <dir>` and what the player sees
```

Play it yourself with the run directory that `new` printed, or hand the run to a model:

```bash
target/release/playtrace act <run-dir> hold right 24
target/release/playtrace play --run <run-dir> --provider local --model qwen3-coder:30b --max-acts 20
target/release/playtrace replay <run-dir>           # plays the recording again and checks every state hash
target/release/playtrace view <run-dir>             # opens the run as a page
```

The other games are in [adapters/README.md](adapters/README.md). To plan your own experiment, read [docs/experiment-howto.md](docs/experiment-howto.md).

**Known limitation.** The text a player gets should hold only what the screen shows, but three of the five included game adapters still add a few facts that aren't on screen, such as the distance to a flagpole far off to the right in Mari0. [adapters/README.md](adapters/README.md#facts-that-are-not-on-screen) lists them. Keep that in mind when you compare these runs with players that see screenshots.

## Write an adapter for your game with an agent

The repository is also a Claude Code plugin. Its commands write an adapter for a game (`/playtrace:adapter`), audit one (`/playtrace:validate`) and improve one (`/playtrace:refine`):

```text
/plugin install playtrace --marketplace vshikhar95/playtrace
```

The plugin brings its own `playtrace` command, so there is nothing to build: on first use it downloads the binary of the plugin's version from GitHub Releases (macOS and Linux, Intel and ARM), checks its checksum and keeps it in `~/.cache/playtrace-bin`. Codex finds the same skill in `.agents/skills` when it is started inside a clone of this repository.

## Run a game as an evaluation

Build with `cargo build --release --locked` and put `target/release` on your PATH. With Node 18+ installed, try a complete game locally.

```sh
playtrace init-js /tmp/signal-crossing --example
playtrace lint /tmp/signal-crossing
playtrace new /tmp/signal-crossing --strict --facts none --seed 17
```

Use the run directory printed by `new` as `RUN` below. A player gets a frozen screen and ordinary controller buttons. A local model can play through the built-in tool loop. An MCP client can use `playtrace mcp --run "$RUN"` instead.

```sh
playtrace play --run "$RUN" --provider local --model "$MODEL" --max-acts 40
playtrace score "$RUN" --goal lit --progress collected --budget-ticks 80
```

Set `MODEL` to an installed tool-capable model on your local Ollama server. The scorer replays inputs, verifies state hashes and game events, and identifies the tick when the beacon actually lit. For a controlled planner–executor comparison, the bundled practice experiment uses matched forks, a versioned executor update, a validation gate and a held-out test. Its default run is offline.

```sh
python3 experiments/controller-practice/practice.py \
  --playtrace target/release/playtrace --out target/practice-offline
```

[Research workflow](experiments/controller-practice/README.md) · [JavaScript adapter hooks and human controls](sdk/js/README.md)

## The base layer

The base layer is what lets AI players play a game and lets you compare them in a pre-registered experiment. It has four parts: a **run store** (a SQLite database that is the record of every run, owned by a per-run daemon), the **MCP player tools** (`step`, `look`, `help`, `note`, `notes`), an **experiment layer** (manifest, ledger, freeze, seal, gates) and a **relay** script that plays a whole experiment. To run one, read `docs/experiment-howto.md`. What was built, what was decided and what is not done yet is `docs/base-layer-design.md` section 12. The numbered decisions, each with its reason, are `docs/base-layer-rulings.md`.

## Build

```bash
cargo build --release
```

The binary is `target/release/playtrace`.

## Hook up a game

Put a `playtrace.toml` in the game's root directory:

```toml
adapter = ["luajit", "tools/playtrace/adapter.lua"]
hash_interval = 60
[settings]
danceAssist = false
[autoplay]            # optional: default `autoplay --interval` / `--reaction` for this game
interval = "0.1s"
```

See `PROTOCOL.md` for every key. An adapter's `hello` says `protocol: "playtrace/1"` (`"playtrace/0"` is accepted as an identical alias); PROTOCOL.md, "Stability", says what is stable. Writing the adapter in Lua? `sdk/lua` has the JSON encoder, state hash, stdio loop and a headless LÖVE kit (`sdk/lua/README.md`). Writing it in C? `sdk/c/playtrace.h` is a single-header kit (stdio loop, JSON writer/reader, FNV dump hashing, stdout protection; `sdk/c/README.md`).

## Play

Interactive (or piped) session. It reads commands on stdin, and the first output line is `run <dir>`:

```bash
playtrace session path/to/game --seed 1 --mode blind
```

```text
hold <button>... <ticks>     hold the buttons for that many ticks
wait <ticks>                 do nothing for that many ticks (`help` says how many ticks make a second)
wait-until <kind>[key=value] [--max <ticks>]
                             do nothing until an event of that game or standard kind (max 60 s by default); an optional
                             data condition is simple equality on one key: `controls[locked=false]`, `say[page=2]`
tap <button> [--until <kind>[key=value]] [--max N] [--press F] [--release F]
                             wait for each page, press F, release F (1 each), until the kind fires (max 50 presses)
look [json]                  perceive (text, or the full perception as JSON)
hash                         state hash at the current tick
layout                       screen layout as JSON (capability `layout`)
quit                         close the run
help                         this text
```

Each response ends with a blank line. `hold` prints `tick N`, then one `event <tick> <kind> [span] <data>` line per event, then the perception text. A bad command prints `error: …` and the session continues. An adapter failure closes the run. EOF detaches: the run stays open for `act`.

One command per process, for agents whose tools are stateless:

```bash
playtrace new path/to/game --seed 1      # prints `run <dir>` and the first perception
playtrace act <run-dir> hold right 30             # replays the run (verifying hashes), steps, prints the result
playtrace act <run-dir> look
playtrace act <run-dir> quit                       # closes the run
```

`new --strict` (also `session --strict`) shows the agent only what was read or derived from the game: the adapter's authored lines, fields and `hint:` lines are hidden, and every later `act` on the run is strict too (`act --strict` forces it for one call). It needs an adapter that labels its content (PROTOCOL.md, "Provenance"); otherwise the text gets a note saying it cannot filter.

**Batching.** `act` and `session` take several commands on one line, separated by `;`: `act <run> "hold right 10; hold jump 5"`. All commands are parsed first, so a typo (exit 2, "command 2 of 3 ... nothing ran") records nothing; then they run in order, each recorded exactly as a separate `act` would (one input line, one `act` event, a hash after each), so the trace, inputs and hashes equal those of separate calls. To keep tokens down the output is `> <command>` followed by that command's `tick N` and events, and only the last command adds the full perception (`look`, `help`, `hash`, `layout` and `quit` are not inputs: send each on its own, never inside a batch). A single command prints as before. The daemon takes the whole line too.

**`tap`** is for paged dialogue and reads like a person pressing A. With `--until <kind>` it is **paced**: it waits with no buttons until the next `dialogue_line` is fully shown (or a `choice`, or the `--until` event; at most `--wait-max` ticks, default 10 s of game time, per page), presses the button for `--press` frames (1), releases it for `--release` frames (1), and repeats, at most `--max` presses (default 50). It never presses while text is still typing, so it does not fast-forward it and pacing-dependent events still fire. Without `--until` it is a single press and release, with no waiting. `--mash` (opt-in) drops the waiting and presses every other frame; in some games that speeds the text up, so avoid it when timing matters. Every `dialogue_line` that fired is printed in order as `say <tick> <speaker>: (page p/n) <line>`; other events print as usual. It always stops at a `choice` (standard or mapped from a game kind) and never picks for you. The waits and presses are recorded as ordinary steps.

`act` exits with status 2 on a usage error and records nothing. Both `act` and `replay` find the game by walking up from the run dir to the nearest `playtrace.toml`; `--game <dir>` overrides that.

Runs are pinned to the game commit they were created on. `new`/`session` refuse a game repo with uncommitted or untracked changes (naming them) unless `--allow-dirty`; a clean commit is extracted once into a read-only cache (`$PLAYTRACE_CACHE`, else `$XDG_CACHE_HOME/playtrace`, else `~/.cache/playtrace`), and `--allow-dirty` copies the working tree into `<run>/snapshot/`. Every later command (`act`, `replay`, `check`, `bundle`, `project`, `judge`, the renderer) runs the adapter from that snapshot, so committing game changes mid-run cannot mix builds. Gitignored, LFS and generated files are not in a snapshot: commit them, use `--allow-dirty`, or generate them with a top-level `prepare = ["cmd", "args"...]` in `playtrace.toml` (run once per snapshot, cwd = the snapshot workdir). `new` fails if an adapter/renderer path that exists in your tree is missing from the snapshot, and warns about ignored files beside the adapter. Snapshots hold only the workdir subtree and hard-link unchanged files to the previous snapshot; `playtrace cache list` shows them and `playtrace cache prune [--keep N] [--older-than DAYS] [--dry-run]` removes the least recently used. To ask whether HEAD still plays a recorded run, use `playtrace replay <run-dir> --against-head`; a divergence prints `REGRESSION: ...` and exits 1. Games outside git (and runs from before pinning) use the live tree.

### Faster act: daemon

`act` replays the whole run each call, which gets slow past ~10k ticks. `playtrace daemon start <run-dir> [--game DIR] [--idle-secs 900]` keeps a live adapter for the run in a background process, reached over a Unix socket named `pt-<first 16 hex of sha256(realpath(workspace) + run id)>.sock` in a private per-user directory (`PROTOCOL.md`, "The daemon's socket"; `playtrace daemon socket <run-dir>` prints the path). While it runs, `act` sends the command there instead of replaying; outputs and the files written (`inputs.jsonl`, `trace.jsonl`, `hashes.jsonl`) are the same as without it. If no daemon answers, `act` silently replays as before. `daemon status <run-dir>` prints `running at tick N` or `not running` (exit 1); `daemon stop <run-dir>` ends it and leaves the run open; `act ... quit` closes the run and ends it too, and so does the idle timeout (the run stays open). Its stderr is appended to `<run-dir>/daemon.log`. A daemon keeps its adapter in its own process group (so the step deadline can kill the adapter and everything it started): a stuck adapter can outlive a killed daemon, and it holds no lock. Two memoryless `act` clients that send the same action at the same head collapse into one step (the second gets the first one's receipt); that is the retry guarantee, not a bug. One daemon serves one command at a time, so concurrent `act`s queue up. Edit the run files by hand only with the daemon stopped (the files are a projection of the workspace database, and are rewritten from it the next time a process takes the run). `playtrace close <run-dir> --reason turn_cap|closed_by_harness|quit` ends a run from outside its engine; it takes the run lock, so stop the daemon first.

### Workspace and run store

A run's record is its rows in one SQLite file, `<workspace>/playtrace.db`. The run directory (`inputs.jsonl`, `trace.jsonl`, `hashes.jsonl`, `wall.jsonl`) is a **projection**: a copy that is rewritten from the database whenever something takes the run's engine. The directory carries a one-line `run.id` file naming its row. Edit the files by hand and they are overwritten.

`PLAYTRACE_WORKSPACE` names the workspace folder. If it is unset, a game's runs folder is its own workspace, which is enough for a playtest. The relay and the experiment tools have no fallback and need the variable. The folder is refused if it is `/`, the home folder or one that contains it, under `~/Desktop`, `~/Documents`, `~/Library/Mobile Documents`, `~/Library/CloudStorage` or `~/Dropbox`, or on a network filesystem.

| Command | What it does |
|---|---|
| `playtrace workspace init` | Create (or check) `$PLAYTRACE_WORKSPACE/playtrace.db`, and nothing else. |
| `playtrace workspace check --runs <runs folder> [--close-orphans]` | List open runs whose directory has no matching `run.id` (a crash can leave one); with `--close-orphans`, close them `closed_by_harness`. |
| `playtrace run-counts <run id or dir>` | Print a closed run's steps, ticks, deaths, episodes and `run_sha256` as JSON. Refuses a run that is still open with exit status 3 (any other failure exits 1). |
| `playtrace export <run id or dir> <out>` | Write a run's files (`header.json`, `inputs.jsonl`, `trace.jsonl`, `hashes.jsonl`, `steps.jsonl`) and print `run_sha256`. Refuses a folder inside a git work tree or one that already holds an export. |
| `playtrace close <run> --reason turn_cap\|closed_by_harness\|quit` | End a run from outside its engine. |
| `playtrace import <legacy dir> [--out DIR] [--game DIR]` | Bring an old run into the store (below). |
| `playtrace workspace migrate [--allow-unsealed]` | Bring the database to this build's schema version, after saving a copy beside it. Refused while a run is being played or an experiment is not sealed (its pinned binary cannot open the new version). |
| `playtrace turns ingest <run-dir>` | Store the run's **model turns**: what each model said, the tools it called and the step each call made, read from the files the player left. `play`, `autoplay` and the relay do this by themselves. |
| `playtrace turns import <run-dir>...` | The same for runs recorded before turns were stored. Give it a whole runs folder: it skips folders that are not in the database and runs that already have turns. |
| `playtrace schema-sha` | Print the hash of the embedded workspace schema; the experiment freeze records it. |

### Legacy runs

A run directory with no `run.id` was recorded before the run store. It is **read-only**: `replay`, `recap`, `bundle`, `judge` and the other readers work on it, while `act`, `daemon`, `autoplay` and `fork` refuse it and name `playtrace import`. A refused command writes nothing into the directory.

```bash
playtrace import <legacy dir> --game <game dir>     # writes <legacy dir>-imported (or --out DIR)
```

The import replays the run to verify it, stores it as one step per input in one transaction, closes it, and writes a new directory. The legacy directory is never changed. One legacy run is one stored run: a second import is refused. An interrupted import is completed by running the same command again. A legacy run that was itself a fork child is imported as a plain run (no parent link).

### Player connectors

Any model can play one run with the same tools (`step`, `look`, `help`; `save_note`, `replace_note` and `list_notes` with a notebook), defined once in `src/player.rs`. The run is bound at launch (flags or `PLAYTRACE_RUN`/`PLAYTRACE_GAME`/`PLAYTRACE_ROLE`/... env), never passed by the model. `step`, `look` and `help` talk to the run's daemon (started on first use), so a retried step is never applied twice; `note`/`notes` spawn this binary.

- `playtrace mcp --run R [--game G] [--notebook NB] [--role player|reflect]`: a stdio MCP server for Claude Code, Codex or any MCP client. Isolated profiles: `players/claude-mcp/` (no Bash, only this server) and `players/codex/` (fresh `CODEX_HOME`).
- `players/langchain/`: any model of an OpenAI-compatible provider (OpenRouter, NVIDIA, Ollama) on LangChain's agent loop, with the same MCP server as its only tools. Set up once with `make langchain`.
- `playtrace play --run R --provider openrouter|gemini|local|openai-responses|anthropic [--model M]`: a built-in tool loop for raw API models, on the Rust library [Rig](https://github.com/0xPlaygrounds/rig) (OpenRouter, Gemini, OpenAI, Anthropic, and any OpenAI-compatible server such as Ollama, llama.cpp or LM Studio). Keys come from env vars only (`OPENROUTER_API_KEY`, `GEMINI_API_KEY`). OpenRouter defaults to `:free` tool models; paid models need `--allow-paid` (deepseek/ only) and `--max-cost-usd`. Writes `<run>/play/` (config, per-request log, transcript) and `<run>/cycle/surface.json`. `--max-acts` (like a run's step budget) counts `step` calls only: a `look` or `help` no longer counts. With `[store] sees = "picture"` in the run's config the player gets the game's own screen as a picture instead of the text (the game needs a `[renderer] frames` command and the model image input). `--stop-on KIND[key=value]` ends the play at an event of the game, such as reaching a goal; `--reasoning none|low|medium|high` sets how long the model thinks. `--host NAME` pins one OpenRouter host.
- `playtrace prompt --role player --transport bash|mcp|api --acts N` prints the player prompts (`relay-0`, `player-1` for Bash, `player-2` for MCP and the tool loop).

Errors come back as tool errors (`error[code]: …`); ticks and status go only to the machine envelope (MCP `_meta["playtrace/envelope"]`). If a `step` result does not arrive, send the same step again: the server looks it up and never runs it twice, and shows a result the player may have missed before anything new runs. `playtrace mcp-timeouts RUN` prints the client tool timeout for a launcher. See "MCP player server" and "playtrace play" in PROTOCOL.md.

**Event conditions.** `wait-until` and `tap --until` take `kind` or `kind[key=value]`. The value is compared with the event's `data[key]`: `false`, `true` and numbers as JSON values, anything else as the string; a plain equality, nothing more (no spaces, no `!=`). `kind` is a game kind or the standard kind it maps to.

### Post-intro start

Games open with a cutscene or a dialogue you do not want to replay for every try. Make the intro once, then fork children from the tick where control returns:

```bash
playtrace new <game> --seed 0                       # prints `run <dir>`; start the first run
playtrace act <run> tap jump --until 'controls[locked=false]'   # paced taps through the dialogue; prints `tick N` when control returns
playtrace fork <run> --at N                         # one child per try: header.parent = {run, N}; each replays before it returns
playtrace act <child> hold right 40 ...
```

The base run stays as it is; `fork` copies it up to the tick (same pinned build), so every child starts with identical state and its header records the parent. `new --from <run>@<tick>` would be the same call as `fork`, so there is no such flag.

`PLAYTRACE_ADAPTER_STDERR=<path>` (env) appends the adapter's stderr to that file instead of inheriting it, so a noisy adapter's log (NXEngine writes about 10 KB per `act`) does not reach an agent reading the CLI output. Unset: inherited.

## Verify

```bash
playtrace replay <run-dir>
```

This replays `inputs.jsonl` against a fresh adapter and checks every hash in `hashes.jsonl`. It prints `ok: replayed N ticks, verified M hashes`. On divergence it exits 1 with `hash mismatch at tick T (last match: tick S)`, which means the divergence happened in ticks S+1 through T. If the adapter has the `state_dump` capability, the error also says what differs: two fresh replays to tick T are compared, and either they disagree (adapter nondeterminism; the first differing dump line is shown with context) or they agree (the recording came from another build). `replay --diff` runs the same two-process comparison at the end of a good run.

This also compares each tick's game events with the trace, as a multiset. On a difference it exits 1 with `event mismatch at tick T`.

## Bring up an adapter

```bash
playtrace lint <game-dir>
```

Checks an adapter without creating a run: two fresh processes run the same scripted session (hello, reset with the first start and seed 0, idle frames, each button held, idle frames; `perceive` in each declared mode, `layout`, `state_hash`, `state_dump`), every payload is validated with the exact path of each bad field, and the processes' hashes are compared tick by tick (the second process splits every step in two, so this catches nondeterminism and non-split-invariant steps). It prints a `✓`/`✗` checklist with a hint per failure and exits 1 on any `✗`. `playtrace lint <game-dir> --stress [--ticks N] [--seed S]` adds a randomized three-process check (plain, randomly split steps, `perceive`/`layout` before every step) that catches impure observation and process-dependent state. Adapters may also declare `hello.hints` (free text such as "walking speed ~ 6 tiles/s"), which `new` and `session` print as `hint: ...` lines for the agent.

## Read a run

```bash
playtrace project <run-dir> screenplay [--from-tick A] [--to-tick B] [--detail short|full]
```

Each projection prints a Markdown document to stdout:

- `screenplay`: scene headings showing who's present, then entrances and exits, player actions, dialogue as a script, and choices with their consequences.
- `gameplay`: challenges, attempts, fails and retries, and the time between decisions.
- `timeline`: every event, one compact line per event.
- `storyboard` (rendered frames per scene panel; needs a `[renderer] frames` plugin) and `staging` (who is on screen, from layout; needs the `layout` capability) are built. `music-cues` is the only stub: it fails with a message naming the inputs it still needs.

Screenplay and gameplay read the standard event vocabulary, which adapters map their kinds onto (see PROTOCOL.md). The screenplay replays the run so it can perceive who is present at each scene heading.

```bash
playtrace export-perfetto <run-dir>    # writes <run-dir>/perfetto.json; open it at ui.perfetto.dev
```

The export has three tracks: spans as slices, agent inputs as slices, and events as instants.

## Agent traces

When an AI coding agent (Claude Code first) plays through `playtrace act`, game time only advances inside acts. `agent-ingest` merges the agent's own OpenTelemetry metadata (prompt counts, model requests with tokens, cost and latency, tool calls with duration) with the game spans each act produced, on two clocks (wall and game).

**Setup.** Run an OpenTelemetry Collector with the config in `otel/collector.yaml` (an `otlp` receiver on 127.0.0.1:4317 and :4318, a `file` exporter writing `./agent-otel.jsonl`, a logs pipeline). The collector is a separate download, not part of this repo: take the `otelcol` core release 0.165.0 (about 42 MB, `otelcol_0.165.0_darwin_arm64.tar.gz`), which includes the otlp receiver and the file exporter. Then start the agent with:

```bash
export CLAUDE_CODE_ENABLE_TELEMETRY=1
export OTEL_LOGS_EXPORTER=otlp
export OTEL_EXPORTER_OTLP_PROTOCOL=http/json      # or grpc
export OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318
export OTEL_LOGS_EXPORT_INTERVAL=1000
export OTEL_LOG_TOOL_DETAILS=1                    # needed to match tool calls to acts by command
export OTEL_LOG_ASSISTANT_RESPONSES=0             # explicit: it falls back to OTEL_LOG_USER_PROMPTS
```

Do not set `OTEL_LOG_RAW_API_BODIES` or `OTEL_LOG_TOOL_CONTENT`. Prompts stay off by default.

```bash
playtrace agent-ingest <run> --otel agent-otel.jsonl [--session ID] [--keep-replies]
playtrace project <run> agent-timeline
playtrace export-perfetto <run>        # adds a second process, "agent (wall clock)"
```

**What is recorded.** Every act appends `{tick, frames, wall_start, wall_end, command, agent_session}` to `<run>/wall.jsonl` (the command line and the `CLAUDE_CODE_SESSION_ID` of the invoking process, also through the daemon; no extra output to the agent, nothing in `trace.jsonl`). A run created with `CLAUDE_CODE_SESSION_ID` set gets `header.agent` (`source`, `session_id`, and the transcript path if the file exists; the transcript is never opened). `agent-ingest` keeps records of the run's sessions (the header's, those in `wall.jsonl`, and any `--session`) and writes `<run>/agent.jsonl` (`schema/agent_event.json`). An act joins a tool call when it ran inside the call's window `[t - duration_ms, t]` (250 ms slack); one call can hold many acts, and with parallel calls the one whose command mentions `playtrace` wins.

**Privacy.** Metadata only, by allowlist. Kept: prompt length, model, token counts, cost, durations, tool name and ids, success, permission decision, status codes, and for Bash the full command (500 chars) only when it invokes `playtrace`; any other Bash call keeps just its program name, since commands can carry secrets (exports, auth headers). Never stored: prompt text, thinking, request or response bodies, tool output and input, error text, and identity attributes (`user.email`, `user.id`, `user.account_uuid`, `organization.id`, ...). Every other event kind is dropped. Reply text is opt-in on both sides: the agent must export it (`OTEL_LOG_ASSISTANT_RESPONSES=1`) and ingest must be told `--keep-replies` (then at most 2000 chars per reply); by default a reply is kept as its length only.

## Check

```bash
playtrace check <run-dir> [--only teleport --only overlap]
```

This replays the run and calls `perceive` and `layout` every `sample_every` ticks and at every event tick. It runs these 16 game-agnostic checks:

- `teleport`
- `story_active`
- `entrances`
- `overlap`
- `contrast`
- `proportions`
- `objective_target`
- `banner`
- `dead_walk`
- `stuck`
- `claims` (reports only, never fails)
- `coverage`
- `hud_words`
- `hud_panels`
- `provenance` (a game-sourced screen box that differs from its drawn sprite: restated rather than read) and `provenance_share` (reports only; also writes the authored share into `checks.json`)

Results go to `<run-dir>/checks.json`, with tick, reason and evidence for each finding, and to `check_failed` events in the trace. A rerun replaces those events instead of adding to them. The command exits 1 if any check fails. Thresholds live under `[checks]` in `playtrace.toml` (see PROTOCOL.md).

```bash
playtrace check <run-dir> --counterfactual [A..B]
```

This replays the range twice, once with the recorded input and once with no input. Without a range it uses every attempt→success/fail bracket. It reports "player input changed nothing" or "changed no outcome" and writes `<run-dir>/counterfactual.json`.

## Bundle

```bash
playtrace bundle <run-dir> 120-480 --frames-every 30 --audio
playtrace bundle <run-dir> 120-480 --frames-at-events
playtrace bundle <run-dir> 120-480 --video
```

This collects one tick range into `<run-dir>/bundles/<from>-<to>/` for a judge: the trace slice, perception and layout at the sampled ticks, the range's check findings, and (via the `[renderer]` plugins and ffmpeg) frames, audio and video, all listed in `manifest.json`. Run `playtrace check` first to include findings.

## Judge

```bash
playtrace judge <run-dir> --aspect staging-continuity --judge claude --k 3
playtrace review-report <run-dir>
```

`judge` builds the projection and bundle for the aspect's rubric, runs the named `[judges.<name>]` plugin `k` times, validates each review and writes it under `<run-dir>/reviews/`; `review-report` summarizes them. Judges are plugins, not dependencies: `judges/cli_judge.py` (Claude Code or Codex CLI) and `judges/openrouter.py` use only the Python 3 stdlib and whatever CLI or API key you already have. See "Judges" in PROTOCOL.md for the contract and config.

## Fork

`playtrace fork <run> --at <tick> [--out DIR]` cuts a run at a tick into a new open run (header plus `parent: {run, tick}`, inputs, events and hashes up to the tick, same pinned build), so `act` or `autoplay` can try something else from there. See "Fork" in PROTOCOL.md.

## Autoplay

```bash
playtrace autoplay <game-dir|run-dir> --policy fast [--planner smart] [--interval 0.25s] [--reaction 0.2s] [--max-time 60s]
```

A fixed-cadence decision loop in game time. Every `--interval` a **policy** plugin answers, for each allowed button, "hold it for the next interval?" (`--action-space buttons`, the default; menu buttons `start`/`select`/`pause`/`menu` are masked unless `--allow-menu-buttons`, more can be dropped with `--exclude-buttons a,b`; opposite directions cancel), or picks one action from a closed enum (`--action-space combos`: `none`, `keep`, each button, and combos of up to `--combo` buttons such as `right+jump`), seeing the observation from `--reaction` ago plus a rolling window of observation deltas. An optional **planner** plugin writes the goal the policy follows, at the start, every `--planner-every`, on scene/objective change and when the player is stuck (`--planner-on`). Token-driven (`--summarize-at`) and periodic calls wait `--planner-min-gap` (3s of game time) after any call; scene, objective and stuck triggers bypass it. The game is frozen while plugins run, so model latency never changes difficulty. A game dir starts a new run (like `new`, with `--seed/--start/--mode/--strict`); a run dir resumes it. Plugins are `[policies.<name>]` and `[planners.<name>]` tables (`cmd`, `model`) in `playtrace.toml`. A policy may also return an optional `confidence` (0 to 1), recorded on its decision. An invalid reply is recorded by length only; `--keep-invalid-raw` stores its text (it can contain a model's reasoning). Every decision and goal lands in the trace (`playtrace project <run> gameplay` shows decisions per challenge and goal changes); the run is ordinary, so `replay` and `act` work on it. Shared player configs can live in a separate file: `--plugins <file.toml>` (or env `PLAYTRACE_PLUGINS`) merges its `[policies.*]`, `[planners.*]` and `[judges.*]` tables with the game's, for `autoplay` and `judge`; a name defined in both is an error, and relative script paths in the file resolve against the file's directory. See "Autoplay" and "Plugins" in PROTOCOL.md for the contract.

### Auto-advance

`autoplay --auto-advance [BUTTON]` (off by default) keeps the policy out of cutscenes. While dialogue is open (the game says controls are locked, or a dialogue box is on screen) the harness presses BUTTON with the same paced rule as `tap`: wait for each page, release, press once, release. It stops at a pending `choice` (the policy or planner picks) and when the dialogue closes. Bare `--auto-advance` picks `confirm`, `interact`, `jump` or `shoot`, whichever the game has; the adapter cannot say which button advances text, so name one when it matters. The presses are harness steps, not decisions: no `decision` events, their `act` events carry `source: "harness"`, they do not count against `--max-time`, and `export-imitation` leaves them out. A stretch ends like a resume: the config segment is written again, so the goal, window and held buttons start fresh (the planner's `start` trigger fires). The mode is recorded in `header.auto_advance` (new runs) and every segment's `auto_advance`. At most 300 presses per stretch and 3000 per invocation, then the policy gets the turn.

## Fact channels

`docs/facts-channels-0.md` is the contract (experimental). What reaches the player:

- **Genre primer.** One fixed sentence for the `platformer/0` profile, shown at `new`/`session` as `primer [profile]: ...` and in the autoplay policy input (`primer: {src: "profile", text}`), in every mode, strict included. A game has the profile when `playtrace.toml` says `profile = "platformer/0"`, or, without that key, when its adapter declares the `takeoff` and `land` kinds (`profile = "none"` turns it off). Recorded in `header.profile`.
- **Told.** Adapter text tagged with the exact prefix `told: ` (hints, and a perception line's `rule`) shows only with `--facts told`. Default: on in assisted without `--strict`, off in blind and strict. `--facts told|experience|none` (a comma list) on `new`, `session`, `act` and `autoplay` overrides: `told` shows it, `experience` alone hides it, `none` hides it and turns EXPERIENCE off. Recorded in `header.facts` (a new run) and each autoplay segment's `facts`; a run without it shows what it always did. `lint` warns (never fails) on near-miss prefixes (`Told:`, ` told:`, `tolld:`) and on untagged hints with a digit next to a unit or physics word.
- **Experience.** For adapters that emit the experimental flight events (`takeoff`, `apex`, `land`; integer tenths of a tile), the core joins them with `inputs.jsonl` and, for autoplay, the decisions, and appends `EXPERIENCE jumps/falls/run` lines to the observation (`act`, `look`, the autoplay policy and planner input), as derived lines tagged `experience-text/0`, the same text live and in `export-imitation`. A hold is shown in frames, plus the decisions inside it for autoplay (`held 13 frames (1 yes at 0.25 s)`); integer math only; up to 3 flights per hold bucket of 4 frames and the best so far, at most 4 buckets; `EXPERIENCE jumps: none yet` before the first flight. Flights closed by neither `land` nor a following `takeoff` (still in the air) are not shown. The lines are a pure function of the run's files at the observation tick, so forks and resumes agree. The flight events are not printed as `event` lines, and are left out of the stuck trigger, checks, the gameplay and timeline projections, deltas and the export `outcome`. `replay --against-head` reports flight events that the recorded header does not declare as `added (not a regression)`.

## Notebook

What a player learns survives the run (`docs/facts-channels-0.md` 12). Notes are off unless the run is started with them (`--preset learn-free`, or `memory.write` in its config); a run without memory settings takes a note only into a notebook named with `--notebook`. The player's tools have the same names: `save_note`, `replace_note`, `list_notes`. The model writes plain text; the tool adds the run, tick, build, writer (mode, strict, facts), `by`, a content id and the last few events as evidence.

```bash
playtrace save-note --run <run> "a full jump rises 3 tiles; hold at least 38 frames"
playtrace replace-note --run <run> <id> "a full jump rises 3 tiles; hold at least 30 frames"
playtrace list-notes --run <run> [--all] [--json]
```

The notes are rows of the workspace database, and the file `<runs_dir>/notebook.jsonl` (`--notebook PATH` picks another: an arm namespace for A/B runs) is written from them after every note. Do not edit the file: notes are refused while it differs from the database, a deleted file is written again, and `playtrace notebook restart FILE` is how to start from empty (the old notes stay in the database). `playtrace notebook import FILE...` stores files from before notes were in the database. Notes are append-only, and a line holds at most 2 KiB besides the text. The latest entry wins, and `list-notes --all` shows the history. Notes made before 2026-12-30 may carry a claim or withdraw another; both are still read, and `list-notes --check` checks the claims. A note from another build shows `[old build]`. Blind and strict readers ignore entries written under told (or the oracle) and `by: human`.

`--notes[=planner|both]` (default off) on `act`, `session` and `autoplay` only decides whether NOTES are shown (`NOTES (yours, may be wrong) 5 of 12:`, at most 5, contradicted last, the id, a status tag and the fact; never the evidence) and whether `help` mentions them. Writing is never prompted. An autoplay invocation reads a content-addressed snapshot `<run>/autoplay/notes/<sha256>.jsonl` (filtered for the run's reader), recorded in the segment (`notes_snapshot: {n, sha256}`) and on every `decision` and `goal` event that was shown it; `export-imitation` rebuilds the NOTES from the snapshot (a run without it is left out), `fork` copies the snapshots of the segments it keeps, and replay never reads any of it. The planner may add `"note": "text"` to its reply; it is appended to the game notebook (by `planner`) and shows from the next segment.

## Export imitation pairs

```bash
playtrace export-imitation <run>... --out <dir> [--mode blind|assisted] [--game DIR] [--include-invalid]
```

Writes `<dir>/examples.jsonl` (all runs, in argument order) and `manifest.json` (runs, counts per run and source, created, schema note): one `(observation, goal, action)` pair per line for fine-tuning a policy. An autoplay run gives one example per `decision`, carrying exactly the input the policy was given (observation at decision tick minus reaction plus its labelled `lines`, deltas, last action, goal, summary, the action enum), the action it emitted (`keep` stays `keep`) and the buttons applied; invalid or errored decisions are skipped unless `--include-invalid`. An act or session run gives one example per `act` (the perception at its tick, no goal, the buttons joined `+`, its frames). `outcome` lists the game event kinds that followed, for reward weighting. Each run is replayed once; `--mode` overrides the observation mode. A run made with a config is exported only when that config has `[data_policy."<provider>/<model>"]` with `train = true` for the player's model, because some providers' terms forbid training on their output. Autoplay runs need `autoplay/config.json`, which `autoplay` writes. Schema: `schema/imitation_example.json`.

## Schema

```bash
playtrace schema    # rewrites schema/; a test fails if the committed copy is stale
```

## Development

```bash
cargo test
```

```bash
cargo clippy --all-targets -- -D warnings   # or: make lint (not part of `make test`)
```

The tests need `python3`, which runs the mock adapter.

Python tests (uv with Python 3.13 from `.python-version`, SQLite >= 3.51.3; `/usr/bin/python3` is too old):

```bash
make venv          # once: `uv sync` creates .venv (git-ignored) from pyproject.toml and uv.lock; `make UV="pmg uv" venv` if uv is a wrapper for you
make test-python   # uv run pytest -q -n auto (ad hoc, serial: uv run pytest path/to/test.py)
```

`relay.sh` uses `.venv/bin/python` when it exists (the start gate runs pytest, so `PY` needs it); set `PY` to use another interpreter.

The relay test plays a whole experiment on the mock game with a stub player (no model, no network): gate, start, fork, play through MCP, note method, ledger row, finish, seal, plus the plumbing cases (`scripts/stage_c/plumbing_run.sh` derives and runs the twin of a real manifest). It builds the binary if it is missing and uses `PY` as above. `ONLY="1 3"` runs just those cases and says the run was partial; `JOBS=4` runs four cases at a time, which `make test-relay` does.

```bash
make test-relay    # builds the release binary, then scripts/stage_c/test_relay.sh
```

`make test-quickstart` runs the README's quickstart experiment, and CI does too. On a pull request CI runs only the suites that the changed files can affect (`scripts/ci_scope.py` holds the rules); on main it runs everything.

`make test` runs everything, in this order and stopping at the first failure: `cargo test` (`make test-rust`), the Python suite (`make test-python`, about 2 minutes in parallel on 10 cores) and the relay test (`make test-relay`). At the last full run: 610 Rust tests, 332 Python tests and 14 relay cases passed.

## Licence

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
