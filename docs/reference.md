# Reference

Every part of the `gruesight` command, with examples. New here? Start with the [quickstart](quickstart.md) and the [overview](overview.md). [PROTOCOL.md](../PROTOCOL.md) is the contract between gruesight and a game adapter.

[Run a game as an evaluation](#run-a-game-as-an-evaluation) · [The base layer](#the-base-layer) · [Hook up a game](#hook-up-a-game) · [Play](#play) · [Verify](#verify) · [Bring up an adapter](#bring-up-an-adapter) · [Read a run](#read-a-run) · [Agent traces](#agent-traces) · [Check](#check) · [Bundle](#bundle) · [Judge](#judge) · [Fork](#fork) · [Autoplay](#autoplay) · [Fact channels](#fact-channels) · [Notebook](#notebook) · [Export imitation pairs](#export-imitation-pairs) · [Schema](#schema)

## Run a game as an evaluation

Build with `cargo build --release --locked` and put `target/release` on your PATH. With Node 18+ installed, try a complete game locally.

```sh
gruesight init-js /tmp/signal-crossing --example
gruesight lint /tmp/signal-crossing
gruesight new /tmp/signal-crossing --strict --facts none --seed 17
```

Use the run directory printed by `new` as `RUN` below. A player gets a frozen screen and ordinary controller buttons. A local model can play through the built-in tool loop. An MCP client can use `gruesight mcp --run "$RUN"` instead.

```sh
gruesight play --run "$RUN" --provider local --model "$MODEL" --max-acts 40
gruesight score "$RUN" --goal lit --progress collected --budget-ticks 80
```

Set `MODEL` to an installed tool-capable model on your local Ollama server. The scorer replays inputs, verifies state hashes and game events, and identifies the tick when the beacon actually lit.

[JavaScript adapter hooks and human controls](../sdk/js/README.md)

## The base layer

The base layer is what lets AI players play a game deterministically and verify every step. It has three parts: a **run store** (a SQLite database that is the record of every run, owned by a per-run daemon), the **player connectors** (MCP player tools `step`/`look`/`help` and the built-in `gruesight play` loop), and a **CLI + JSON seam** (`config check`, `run-counts`, `version`, `export`) that external multi-run experiment runners build on. For how the parts fit together in code, see [architecture.md](architecture.md).

## Hook up a game

Put a `gruesight.toml` in the game's root directory:

```toml
adapter = ["luajit", "tools/gruesight/adapter.lua"]
hash_interval = 60
[settings]
danceAssist = false
[autoplay]            # optional: default `autoplay --interval` / `--reaction` for this game
interval = "0.1s"
```

See `PROTOCOL.md` for every key. An adapter's `hello` says `protocol: "gruesight/1"` (legacy `"playtrace/1"` and `"playtrace/0"` are still accepted for replaying historical runs); PROTOCOL.md, "Stability", says what is stable. Writing the adapter in Lua? `sdk/lua` has the JSON encoder, state hash, stdio loop and a headless LÖVE kit (`sdk/lua/README.md`). Writing it in C? `sdk/c/gruesight.h` is a single-header kit (stdio loop, JSON writer/reader, FNV dump hashing, stdout protection; `sdk/c/README.md`).

## Play

Interactive (or piped) session. It reads commands on stdin, and the first output line is `run <dir>`:

```bash
gruesight session path/to/game --seed 1 --mode blind
```

```text
hold <button>... <ticks>     hold the buttons for that many ticks
wait <ticks>                 do nothing for that many ticks (`help` says how many ticks make a second)
wait-until <kind>[key=value] [--max <ticks>]
                             do nothing until an event of that game or standard kind (max 60 s by default); an optional
                             data condition is simple equality on one key: `controls[locked=false]`, `say[page=2]`
tap <button> [--until <kind>[key=value]] [--max N] [--press F] [--release F]
                             wait for each page, press F, release F (1 each), until the kind fires (max 50 presses)
stop-if <kind>[key=value]    at the start of a `;` list: the whole call stops at the first such event, and the
                             inputs after it are not run
look [json]                  perceive (text, or the full perception as JSON)
hash                         state hash at the current tick
layout                       screen layout as JSON (capability `layout`)
quit                         close the run
help                         this text
```

Each response ends with a blank line. `hold` prints `tick N`, then one `event <tick> <kind> [span] <data>` line per event, then the perception text. A bad command prints `error: …` and the session continues. An adapter failure closes the run. EOF detaches: the run stays open for `act`.

One command per process, for agents whose tools are stateless:

```bash
gruesight new path/to/game --seed 1      # prints `run <dir>` and the first perception
gruesight act <run-dir> hold right 30             # replays the run (verifying hashes), steps, prints the result
gruesight act <run-dir> look
gruesight act <run-dir> quit                       # closes the run
```

`new --strict` (also `session --strict`) shows the agent only what was read or derived from the game: the adapter's authored lines, fields and `hint:` lines are hidden, and every later `act` on the run is strict too (`act --strict` forces it for one call). It needs an adapter that labels its content (PROTOCOL.md, "Provenance"); otherwise the text gets a note saying it cannot filter.

**Batching.** `act` and `session` take several commands on one line, separated by `;`: `act <run> "hold right 10; hold jump 5"`. All commands are parsed first, so a typo (exit 2, "command 2 of 3 ... nothing ran") records nothing; then they run in order, each recorded exactly as a separate `act` would (one input line, one `act` event, a hash after each), so the trace, inputs and hashes equal those of separate calls. To keep tokens down the output is `> <command>` followed by that command's `tick N` and events, and only the last command adds the full perception (`look`, `help`, `hash`, `layout` and `quit` are not inputs: send each on its own, never inside a batch). A single command prints as before. The daemon takes the whole line too.

**`stop-if`** lets a player ask for control back early. `act <run> "stop-if creature_seen; hold right 10; hold up 5"` stops on the tick a creature comes into view: the rest of that input and the inputs after it are not run, and the last line says so (`Stopped by creature_seen at tick 14, as you asked. Whatever was left of this step was not run.`). It counts as one step. Several `stop-if` may come first; any of them stops the call. `help` lists the game's event kinds.

**`tap`** is for paged dialogue and reads like a person pressing A. With `--until <kind>` it is **paced**: it waits with no buttons until the next `dialogue_line` is fully shown (or a `choice`, or the `--until` event; at most `--wait-max` ticks, default 10 s of game time, per page), presses the button for `--press` frames (1), releases it for `--release` frames (1), and repeats, at most `--max` presses (default 50). It never presses while text is still typing, so it does not fast-forward it and pacing-dependent events still fire. Without `--until` it is a single press and release, with no waiting. `--mash` (opt-in) drops the waiting and presses every other frame; in some games that speeds the text up, so avoid it when timing matters. Every `dialogue_line` that fired is printed in order as `say <tick> <speaker>: (page p/n) <line>`; other events print as usual. It always stops at a `choice` (standard or mapped from a game kind) and never picks for you. The waits and presses are recorded as ordinary steps.

`act` exits with status 2 on a usage error and records nothing. Both `act` and `replay` find the game by walking up from the run dir to the nearest `gruesight.toml`; `--game <dir>` overrides that.

Runs are pinned to the game commit they were created on. `new`/`session` refuse a game repo with uncommitted or untracked changes (naming them) unless `--allow-dirty`; a clean commit is extracted once into a read-only cache (`$GRUESIGHT_CACHE`, else `$XDG_CACHE_HOME/gruesight`, else `~/.cache/gruesight`), and `--allow-dirty` copies the working tree into `<run>/snapshot/`. Every later command (`act`, `replay`, `check`, `bundle`, `project`, `judge`, the renderer) runs the adapter from that snapshot, so committing game changes mid-run cannot mix builds. Gitignored, LFS and generated files are not in a snapshot: commit them, use `--allow-dirty`, or generate them with a top-level `prepare = ["cmd", "args"...]` in `gruesight.toml` (run once per snapshot, cwd = the snapshot workdir). `new` fails if an adapter/renderer path that exists in your tree is missing from the snapshot, and warns about ignored files beside the adapter. Snapshots hold only the workdir subtree and hard-link unchanged files to the previous snapshot; `gruesight cache list` shows them and `gruesight cache prune [--keep N] [--older-than DAYS] [--dry-run]` removes the least recently used. To ask whether HEAD still plays a recorded run, use `gruesight replay <run-dir> --against-head`; a divergence prints `REGRESSION: ...` and exits 1. Games outside git (and runs from before pinning) use the live tree.

### Faster act: daemon

`act` replays the whole run each call, which gets slow past ~10k ticks. `gruesight daemon start <run-dir> [--game DIR] [--idle-secs 900]` keeps a live adapter for the run in a background process, reached over a Unix socket named `pt-<first 16 hex of sha256(realpath(workspace) + run id)>.sock` in a private per-user directory (`PROTOCOL.md`, "The daemon's socket"; `gruesight daemon socket <run-dir>` prints the path). While it runs, `act` sends the command there instead of replaying; outputs and the files written (`inputs.jsonl`, `trace.jsonl`, `hashes.jsonl`) are the same as without it. If no daemon answers, `act` silently replays as before. `daemon status <run-dir>` prints `running at tick N` or `not running` (exit 1); `daemon stop <run-dir>` ends it and leaves the run open; `act ... quit` closes the run and ends it too, and so does the idle timeout (the run stays open). Its stderr is appended to `<run-dir>/daemon.log`. A daemon keeps its adapter in its own process group (so the step deadline can kill the adapter and everything it started): a stuck adapter can outlive a killed daemon, and it holds no lock. Two memoryless `act` clients that send the same action at the same head collapse into one step (the second gets the first one's receipt); that is the retry guarantee, not a bug. One daemon serves one command at a time, so concurrent `act`s queue up. Edit the run files by hand only with the daemon stopped (the files are a projection of the workspace database, and are rewritten from it the next time a process takes the run). `gruesight close <run-dir> --reason turn_cap|closed_by_harness|quit` ends a run from outside its engine; it takes the run lock, so stop the daemon first.

### A goal, a loss and limits

A run can be told what ends it. The settings go in the `[store]` table of its config (`new`, `session`, `fork` and `autoplay` take `--config FILE`):

```toml
[store]
goal = "depth[place=Depth 2]"        # the game event that reaches the goal: kind, or kind[key=value]
goal_text = "Reach the second level of the dungeon"   # the words every player reads (default: the event itself)
lose = "death"                       # the game event that loses the run (default: none, so a run plays on after a death)
tick_budget = 600                    # ticks the run may play
step_budget = 200                    # steps (calls) the run may play
budget_shown = "every_step"          # hidden (default), start or every_step: whether the player is told the limits
```

The game confirms the goal: a run ends when the adapter reports the event, never because a model says so. It ends on the very tick, even in the middle of a step, and the rest of the step is not run. If one tick brings both the loss and the goal, the run is lost; a goal on the last tick counts as reached. A fork counts its ticks from the cut.

Every player reads the same goal line: in the MCP server's instructions, the prompt, `help`, and what `new` and `session` print. The run's last event, `run_end` in `trace.jsonl`, and `gruesight run-counts` give the reason:

| Reason | Meaning |
|---|---|
| `goal_reached` | The game reported the goal event. |
| `lost` | The game reported the losing event. |
| `tick_budget`, `step_budget` | The run used up its ticks or its steps. |
| `player_stuck` | The player kept answering without playing. This says nothing about the game. |
| `quit`, `closed_by_harness`, `turn_cap` | The player, the harness or the limit on model turns ended it earlier. |
| `adapter_failed` | The game stopped working (`adapter_error` in `trace.jsonl`). |

**A player that stops early is told to go on.** While a run with a goal or a budget is not over, a player that stops calling tools gets a reminder such as `The run continues: the goal is not reached yet. Keep playing.` (what is left of a budget is added only when `budget_shown` lets the player know it). After `max_resumes` reminders in a row (default 5) with no step after any of them, the run closes as `player_stuck`. It works the same for every player: the built-in and LangChain players ask in their own loop, and Claude Code and Codex ask through a Stop hook, a small command they run when they want to end, so they go on in the same session. Set `continue_until_budget = false` to let players stop when they like, or `max_resumes = N` for more or fewer reminders. Each reminder is a line in the run's `reminders.jsonl`. Your own launcher can use the same rule: `gruesight resume-prompt RUN` prints the reminder, or nothing when the player may stop, and `--hook` prints it as a Stop hook's answer.

`gruesight score RUN` with no `--goal` scores a run by its own goal and ticks, whoever played it.

### Workspace and run store

A run's record is its rows in one SQLite file, `<workspace>/gruesight.db`. The run directory (`inputs.jsonl`, `trace.jsonl`, `hashes.jsonl`, `wall.jsonl`) is a **projection**: a copy that is rewritten from the database whenever something takes the run's engine. The directory carries a one-line `run.id` file naming its row. Edit the files by hand and they are overwritten.

`GRUESIGHT_WORKSPACE` names the workspace folder. If it is unset, a game's runs folder is its own workspace, which is enough for a playtest. The relay and the experiment tools have no fallback and need the variable. The folder is refused if it is `/`, the home folder or one that contains it, under `~/Desktop`, `~/Documents`, `~/Library/Mobile Documents`, `~/Library/CloudStorage` or `~/Dropbox`, or on a network filesystem.

| Command | What it does |
|---|---|
| `gruesight workspace init` | Create (or check) `$GRUESIGHT_WORKSPACE/gruesight.db`, and nothing else. |
| `gruesight workspace check --runs <runs folder> [--close-orphans]` | List open runs whose directory has no matching `run.id` (a crash can leave one); with `--close-orphans`, close them `closed_by_harness`. |
| `gruesight run-counts <run id or dir>` | Print a closed run's steps, ticks, deaths, episodes and `run_sha256` as JSON. Refuses a run that is still open with exit status 3 (any other failure exits 1). |
| `gruesight config check <file> [--json]` | Validate a config file as if for a standalone `new` run (syntax, keys, preset, `facts` rules, `[store]` values, and `lexicon`+`goal` requiring `goal_text`) and print its normalized `config_sha256` and effective `[store]` settings. `goal_text` without `goal` (permitted on `fork`) and relative paths are deferred; parent-dependent `fork` checks (fixed `mode`, tightening-only `facts`, and `window = "fork"`) run on `fork`. In the JSON `store` object, `goal`, `goal_text`, `lose`, `tick_budget`, `step_budget`, `turn_cap`, `note_limit`, `budget_shown`, `claims_told`, and `transport` live on the `runs` row in `gruesight.db` (`transport` is `null` when left to env at run creation); the remaining keys (`step_deadline_secs`, `rebuild_secs`, `continue_until_budget`, `max_resumes`, `told_placement`, `why`, `history_steps`, `sees`) are read at runtime from `<run>/config.toml`. |
| `gruesight version [--json]` | Print this binary's version, build git sha, and workspace schema identity (`--json` prints `version`, `core_sha`, `schema_version`, `schema_sha`). `core_sha` is stamped at build time (ending in `-dirty` when built with uncommitted tracked edits, or `null` when git was unavailable). |
| `gruesight export <run id or dir> <out>` | Write a run's files (`header.json`, `inputs.jsonl`, `trace.jsonl`, `hashes.jsonl`, `steps.jsonl`), the record of who played (below) and print `run_sha256`. Refuses a folder inside a git work tree or one that already holds an export. |
| `gruesight close <run> --reason turn_cap\|closed_by_harness\|quit` | End a run from outside its engine. |
| `gruesight import <legacy dir> [--out DIR] [--game DIR]` | Bring an old run into the store (below). |
| `gruesight workspace migrate [--allow-unsealed]` | Bring the database to this build's schema version, after saving a copy beside it. Refused while a run is being played or an experiment is not sealed (its pinned binary cannot open the new version). |
| `gruesight turns ingest <run-dir>` | Store the run's **model turns**: what each model said, the tools it called and the step each call made, read from the files the player left. `play`, `autoplay` and the relay do this by themselves. |
| `gruesight turns import <run-dir>...` | The same for runs recorded before turns were stored. Give it a whole runs folder: it skips folders that are not in the database and runs that already have turns. |
| `gruesight schema-sha` | Print the hash of the embedded workspace schema; the experiment freeze records it. |

### Who played

The database keeps, beside each run, who made its calls. A **session** is calls made under one identity: the kind of player (`model`, `person`, `script` or `unknown`), the client and model, the hashes of the prompts, help and tool list (the texts are kept once each), every resolved setting, the play limits, the build of gruesight, and what the notebook showed. `play`, `mcp` and `autoplay` fill it themselves. `act` and `session` cannot know who is typing: pass `--as person`, `--as script` or `--as model:<id>`, or the session is `unknown`. A `play` run also records why it stopped and which model and host answered. Calls that ran nothing are kept with their reason. A fork keeps the sessions of the steps it inherits.

A run made before this has none of these rows: read that as not recorded.

`export` writes them beside the five run files, which with `run_sha256` are unchanged: `sessions.jsonl` (each session, its identity and how it ended), `texts.jsonl` (the prompts, help and tool lists the sessions name by hash), `observations.jsonl` (the text the player was shown; not the pictures), `calls.jsonl` (which session made each step, and the calls that ran nothing), `skills.jsonl`, `notes.jsonl` (the notes whose evidence is this run) and `export.json`: the format number (2), each file's hash and `record_sha256` over all of them. An export therefore holds the prompts and what the player saw: read it before you publish it. The record files hold no wall-clock time, command line, key name or server URL. `header.json` and `trace.jsonl` are as they always were, and a run made inside a Claude Code session names that session's transcript path there.

### Legacy runs

A run directory with no `run.id` was recorded before the run store. It is **read-only**: `replay`, `recap`, `bundle`, `judge` and the other readers work on it, while `act`, `daemon`, `autoplay` and `fork` refuse it and name `gruesight import`. A refused command writes nothing into the directory.

```bash
gruesight import <legacy dir> --game <game dir>     # writes <legacy dir>-imported (or --out DIR)
```

The import replays the run to verify it, stores it as one step per input in one transaction, closes it, and writes a new directory. The legacy directory is never changed. One legacy run is one stored run: a second import is refused. An interrupted import is completed by running the same command again. A legacy run that was itself a fork child is imported as a plain run (no parent link).

### Player connectors

Any model can play one run with the same tools (`step`, `look`, `help`; with notes turned on also `save_note`, `replace_note`, `list_notes`), defined once in `src/player.rs`. The run is bound at launch (flags or `GRUESIGHT_RUN`/`GRUESIGHT_GAME`/`GRUESIGHT_ROLE`/... env), never passed by the model. `step`, `look` and `help` talk to the run's daemon (started on first use), so a retried step is never applied twice; the note tools spawn this binary.

- `gruesight mcp --run R [--game G] [--notebook NB] [--role player|reflect]`: a stdio MCP server for Claude Code, Codex or any MCP client. Isolated multi-run player launchers live in the companion `gruesight-experiments` repository.
- `gruesight play --run R --provider openrouter|nvidia|openai-chat|gemini|local|openai-responses|anthropic [--base-url URL] [--api-key-env VAR] [--model M]`: a built-in tool loop for raw API models, on the Rust library [Rig](https://github.com/0xPlaygrounds/rig). `nvidia` targets NVIDIA NIM (`https://integrate.api.nvidia.com/v1`, `NVIDIA_API_KEY`); `openai-chat` targets any OpenAI Chat Completions endpoint (OpenAI, DeepSeek, Groq, Together, Fireworks, Z.ai, or a LiteLLM proxy fronting AWS Bedrock, Google Vertex AI, or Azure AI Foundry) using `--base-url` and `--api-key-env` (defaults: `https://api.openai.com/v1` and `OPENAI_API_KEY`; passing `--base-url` on `openai-chat` or `nvidia` requires `--api-key-env` so the default key is never sent to another host); `local` targets any keyless local server such as Ollama, llama.cpp, or LM Studio (or pass `--api-key-env` if your server requires a key). Keys come from uppercase env var names only (never raw keys on the CLI). OpenRouter defaults to `:free` tool models; paid models need `--allow-paid` and `--max-cost-usd` (and `openrouter.ai` URLs require `--provider openrouter`). Budget caps apply per invocation: `--max-tokens N` caps input + output tokens on every provider (stopping with `tokens_unknown` if a response omits token counts), while `--max-cost-usd` is strictly for provider-reported JSON body `usage.cost` (OpenRouter, or an `openai-chat` proxy that emits it; refused upfront on `anthropic`, `gemini`, `openai-responses` and `nvidia`, and stops with `cost_unknown` if an `openai-chat` endpoint omits it; `--allow-unknown-cost`, for `openai-chat` with `--max-tokens` only, lifts that stop, so the token cap holds the spend when no cost comes back and `--max-cost-usd` still caps what is reported). Writes `<run>/play/` (config, per-request log, transcript) and `<run>/cycle/surface.json`. `--max-acts` (like a run's step budget) counts `step` calls only: a `look` or `help` no longer counts. With `[store] sees = "picture"` in the run's config the player gets the game's own screen as a picture instead of the text (the game needs a `[renderer] frames` command and the model image input). `--stop-on KIND[key=value]` ends the play at an event of the game, such as reaching a goal; `--reasoning none|low|medium|high` sets how long the model thinks on OpenAI Chat providers. `--host NAME` pins one OpenRouter host.
- `gruesight prompt --role player --transport bash|mcp|api --acts N` prints the player prompts (`relay-0`, `player-1` for Bash, `player-2` for MCP and the tool loop).

Errors come back as tool errors (`error[code]: …`); ticks and status go only to the machine envelope (MCP `_meta["gruesight/envelope"]`). If a `step` result does not arrive, send the same step again: the server looks it up and never runs it twice, and shows a result the player may have missed before anything new runs. `gruesight mcp-timeouts RUN` prints the client tool timeout for a launcher. See "MCP player server" and "gruesight play" in PROTOCOL.md.

**Event conditions.** `wait-until` and `tap --until` take `kind` or `kind[key=value]`. The value is compared with the event's `data[key]`: `false`, `true` and numbers as JSON values, anything else as the string; a plain equality, nothing more (no spaces, no `!=`). `kind` is a game kind or the standard kind it maps to.

### Post-intro start

Games open with a cutscene or a dialogue you do not want to replay for every try. Make the intro once, then fork children from the tick where control returns:

```bash
gruesight new <game> --seed 0                       # prints `run <dir>`; start the first run
gruesight act <run> tap jump --until 'controls[locked=false]'   # paced taps through the dialogue; prints `tick N` when control returns
gruesight fork <run> --at N                         # one child per try: header.parent = {run, N}; each replays before it returns
gruesight act <child> hold right 40 ...
```

The base run stays as it is; `fork` copies it up to the tick (same pinned build), so every child starts with identical state and its header records the parent. `new --from <run>@<tick>` would be the same call as `fork`, so there is no such flag.

`GRUESIGHT_ADAPTER_STDERR=<path>` (env) appends the adapter's stderr to that file instead of inheriting it, so a noisy adapter's log (NXEngine writes about 10 KB per `act`) does not reach an agent reading the CLI output. Unset: inherited.

## Verify

```bash
gruesight replay <run-dir>
```

This replays `inputs.jsonl` against a fresh adapter and checks every hash in `hashes.jsonl`. It prints `ok: replayed N ticks, verified M hashes`. On divergence it exits 1 with `hash mismatch at tick T (last match: tick S)`, which means the divergence happened in ticks S+1 through T. If the adapter has the `state_dump` capability, the error also says what differs: two fresh replays to tick T are compared, and either they disagree (adapter nondeterminism; the first differing dump line is shown with context) or they agree (the recording came from another build). `replay --diff` runs the same two-process comparison at the end of a good run.

This also compares each tick's game events with the trace, as a multiset. On a difference it exits 1 with `event mismatch at tick T`.

## Bring up an adapter

```bash
gruesight lint <game-dir>
```

Checks an adapter without creating a run: two fresh processes run the same scripted session (hello, reset with the first start and seed 0, idle frames, each button held, idle frames; `perceive` in each declared mode, `layout`, `state_hash`, `state_dump`), every payload is validated with the exact path of each bad field, and the processes' hashes are compared tick by tick (the second process splits every step in two, so this catches nondeterminism and non-split-invariant steps). It prints a `✓`/`✗` checklist with a hint per failure and exits 1 on any `✗`. `gruesight lint <game-dir> --stress [--ticks N] [--seed S]` adds a randomized three-process check (plain, randomly split steps, `perceive`/`layout` before every step) that catches impure observation and process-dependent state. Adapters may also declare `hello.hints` (free text such as "walking speed ~ 6 tiles/s"), which `new` and `session` print as `hint: ...` lines for the agent.

## Read a run

```bash
gruesight project <run-dir> screenplay [--from-tick A] [--to-tick B] [--detail short|full]
```

Each projection prints a Markdown document to stdout:

- `screenplay`: scene headings showing who's present, then entrances and exits, player actions, dialogue as a script, and choices with their consequences.
- `gameplay`: challenges, attempts, fails and retries, and the time between decisions.
- `timeline`: every event, one compact line per event.
- `storyboard` (rendered frames per scene panel; needs a `[renderer] frames` plugin) and `staging` (who is on screen, from layout; needs the `layout` capability) are built. `music-cues` is the only stub: it fails with a message naming the inputs it still needs.

Screenplay and gameplay read the standard event vocabulary, which adapters map their kinds onto (see PROTOCOL.md). The screenplay replays the run so it can perceive who is present at each scene heading.

```bash
gruesight export-perfetto <run-dir>    # writes <run-dir>/perfetto.json; open it at ui.perfetto.dev
```

The export has three tracks: spans as slices, agent inputs as slices, and events as instants.

## Agent traces

When an AI coding agent (Claude Code first) plays through `gruesight act`, game time only advances inside acts. `agent-ingest` merges the agent's own OpenTelemetry metadata (prompt counts, model requests with tokens, cost and latency, tool calls with duration) with the game spans each act produced, on two clocks (wall and game).

**Setup.** Run an OpenTelemetry Collector with an `otlp` receiver on `127.0.0.1:4317` and `:4318`, a `file` exporter writing `./agent-otel.jsonl`, and a logs pipeline. The collector is a separate download, not part of this repo: take the `otelcol` core release 0.165.0 (about 42 MB, `otelcol_0.165.0_darwin_arm64.tar.gz`), which includes the otlp receiver and the file exporter. Then start the agent with:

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
gruesight agent-ingest <run> --otel agent-otel.jsonl [--session ID] [--keep-replies]
gruesight project <run> agent-timeline
gruesight export-perfetto <run>        # adds a second process, "agent (wall clock)"
```

**What is recorded.** Every act appends `{tick, frames, wall_start, wall_end, command, agent_session}` to `<run>/wall.jsonl` (the command line and the `CLAUDE_CODE_SESSION_ID` of the invoking process, also through the daemon; no extra output to the agent, nothing in `trace.jsonl`). A run created with `CLAUDE_CODE_SESSION_ID` set gets `header.agent` (`source`, `session_id`, and the transcript path if the file exists; the transcript is never opened). `agent-ingest` keeps records of the run's sessions (the header's, those in `wall.jsonl`, and any `--session`) and writes `<run>/agent.jsonl` (`schema/agent_event.json`). An act joins a tool call when it ran inside the call's window `[t - duration_ms, t]` (250 ms slack); one call can hold many acts, and with parallel calls the one whose command mentions `gruesight` wins.

**Privacy.** Metadata only, by allowlist. Kept: prompt length, model, token counts, cost, durations, tool name and ids, success, permission decision, status codes, and for Bash the full command (500 chars) only when it invokes `gruesight`; any other Bash call keeps just its program name, since commands can carry secrets (exports, auth headers). Never stored: prompt text, thinking, request or response bodies, tool output and input, error text, and identity attributes (`user.email`, `user.id`, `user.account_uuid`, `organization.id`, ...). Every other event kind is dropped. Reply text is opt-in on both sides: the agent must export it (`OTEL_LOG_ASSISTANT_RESPONSES=1`) and ingest must be told `--keep-replies` (then at most 2000 chars per reply); by default a reply is kept as its length only.

## Check

```bash
gruesight check <run-dir> [--only teleport --only overlap]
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

Results go to `<run-dir>/checks.json`, with tick, reason and evidence for each finding, and to `check_failed` events in the trace. A rerun replaces those events instead of adding to them. The command exits 1 if any check fails. Thresholds live under `[checks]` in `gruesight.toml` (see PROTOCOL.md).

```bash
gruesight check <run-dir> --counterfactual [A..B]
```

This replays the range twice, once with the recorded input and once with no input. Without a range it uses every attempt→success/fail bracket. It reports "player input changed nothing" or "changed no outcome" and writes `<run-dir>/counterfactual.json`.

## Bundle

```bash
gruesight bundle <run-dir> 120-480 --frames-every 30 --audio
gruesight bundle <run-dir> 120-480 --frames-at-events
gruesight bundle <run-dir> 120-480 --video
```

This collects one tick range into `<run-dir>/bundles/<from>-<to>/` for a judge: the trace slice, perception and layout at the sampled ticks, the range's check findings, and (via the `[renderer]` plugins and ffmpeg) frames, audio and video, all listed in `manifest.json`. Run `gruesight check` first to include findings.

## Judge

```bash
gruesight judge <run-dir> --aspect staging-continuity --judge claude --k 3
gruesight review-report <run-dir>
```

`judge` builds the projection and bundle for the aspect's rubric, runs the named `[judges.<name>]` plugin `k` times, validates each review and writes it under `<run-dir>/reviews/`; `review-report` summarizes them. Judges are plugins, not dependencies: `judges/cli_judge.py` (Claude Code or Codex CLI) and `judges/openrouter.py` use only the Python 3 stdlib and whatever CLI or API key you already have. See "Judges" in PROTOCOL.md for the contract and config.

## Fork

`gruesight fork <run> --at <tick> [--out DIR]` cuts a run at a tick into a new open run (header plus `parent: {run, tick}`, inputs, events and hashes up to the tick, same pinned build), so `act` or `autoplay` can try something else from there. See "Fork" in PROTOCOL.md.

## Autoplay

```bash
gruesight autoplay <game-dir|run-dir> --policy fast [--planner smart] [--interval 0.25s] [--reaction 0.2s] [--max-time 60s]
```

A fixed-cadence decision loop in game time. Every `--interval` a **policy** plugin answers, for each allowed button, "hold it for the next interval?" (`--action-space buttons`, the default; menu buttons `start`/`select`/`pause`/`menu` are masked unless `--allow-menu-buttons`, more can be dropped with `--exclude-buttons a,b`; opposite directions cancel), or picks one action from a closed enum (`--action-space combos`: `none`, `keep`, each button, and combos of up to `--combo` buttons such as `right+jump`), seeing the observation from `--reaction` ago plus a rolling window of observation deltas. An optional **planner** plugin writes the goal the policy follows, at the start, every `--planner-every`, on scene/objective change and when the player is stuck (`--planner-on`). Token-driven (`--summarize-at`) and periodic calls wait `--planner-min-gap` (3s of game time) after any call; scene, objective and stuck triggers bypass it. The game is frozen while plugins run, so model latency never changes difficulty. A game dir starts a new run (like `new`, with `--seed/--start/--mode/--strict`); a run dir resumes it. Plugins are `[policies.<name>]` and `[planners.<name>]` tables (`cmd`, `model`) in `gruesight.toml`. A policy may also return an optional `confidence` (0 to 1), recorded on its decision. An invalid reply is recorded by length only; `--keep-invalid-raw` stores its text (it can contain a model's reasoning). Every decision and goal lands in the trace (`gruesight project <run> gameplay` shows decisions per challenge and goal changes); the run is ordinary, so `replay` and `act` work on it. Shared player configs can live in a separate file: `--plugins <file.toml>` (or env `GRUESIGHT_PLUGINS`) merges its `[policies.*]`, `[planners.*]` and `[judges.*]` tables with the game's, for `autoplay` and `judge`; a name defined in both is an error, and relative script paths in the file resolve against the file's directory. See "Autoplay" and "Plugins" in PROTOCOL.md for the contract.

### Auto-advance

`autoplay --auto-advance [BUTTON]` (off by default) keeps the policy out of cutscenes. While dialogue is open (the game says controls are locked, or a dialogue box is on screen) the harness presses BUTTON with the same paced rule as `tap`: wait for each page, release, press once, release. It stops at a pending `choice` (the policy or planner picks) and when the dialogue closes. Bare `--auto-advance` picks `confirm`, `interact`, `jump` or `shoot`, whichever the game has; the adapter cannot say which button advances text, so name one when it matters. The presses are harness steps, not decisions: no `decision` events, their `act` events carry `source: "harness"`, they do not count against `--max-time`, and `export-imitation` leaves them out. A stretch ends like a resume: the config segment is written again, so the goal, window and held buttons start fresh (the planner's `start` trigger fires). The mode is recorded in `header.auto_advance` (new runs) and every segment's `auto_advance`. At most 300 presses per stretch and 3000 per invocation, then the policy gets the turn.

## Fact channels

Experimental contract for what facts reach the player (wire details in `PROTOCOL.md`):

- **Interface vs. told:** "Would this still be true if the game's physics were retuned?" Yes = **interface** (what a button does, units, tick rate — never gated). No = **told** (speeds, jump heights, tactics — tagged with `told: ` and gated by `--facts told`).
- **Genre primer.** One fixed sentence for the `platformer/0` profile, shown at `new`/`session` as `primer [profile]: ...` and in the autoplay policy input (`primer: {src: "profile", text}`), in every mode, strict included. A game has the profile when `gruesight.toml` says `profile = "platformer/0"`, or, without that key, when its adapter declares the `takeoff` and `land` kinds (`profile = "none"` turns it off). Recorded in `header.profile`.
- **Told.** Adapter text tagged with the exact prefix `told: ` (hints, and a perception line's `rule`) shows only with `--facts told`. Default: on in assisted without `--strict`, off in blind and strict. `--facts told|experience|none` (a comma list) on `new`, `session`, `act` and `autoplay` overrides: `told` shows it, `experience` alone hides it, `none` hides it and turns EXPERIENCE off. Recorded in `header.facts` (a new run) and each autoplay segment's `facts`; a run without it shows what it always did. `lint` warns (never fails) on near-miss prefixes (`Told:`, ` told:`, `tolld:`) and on untagged hints with a digit next to a unit or physics word.
- **Experience.** For adapters that emit the experimental flight events (`takeoff`, `apex`, `land`; integer tenths of a tile), the core joins them with `inputs.jsonl` and, for autoplay, the decisions, and appends `EXPERIENCE jumps/falls/run` lines to the observation (`act`, `look`, the autoplay policy and planner input), as derived lines tagged `experience-text/0`, the same text live and in `export-imitation`. A hold is shown in frames, plus the decisions inside it for autoplay (`held 13 frames (1 yes at 0.25 s)`); integer math only; up to 3 flights per hold bucket of 4 frames and the best so far, at most 4 buckets; `EXPERIENCE jumps: none yet` before the first flight. Flights closed by neither `land` nor a following `takeoff` (still in the air) are not shown. The lines are a pure function of the run's files at the observation tick, so forks and resumes agree. The flight events are not printed as `event` lines, and are left out of the stuck trigger, checks, the gameplay and timeline projections, deltas and the export `outcome`. `replay --against-head` reports flight events that the recorded header does not declare as `added (not a regression)`.

## Notebook

An optional extra: a player can keep notes that outlast the run. Notes are off unless the run is started with them (`--preset learn-free`, or `memory.write` in its config); a run without memory settings takes a note only into a notebook named with `--notebook`. The player's tools have the same names: `save_note`, `replace_note`, `list_notes`. The model writes plain text; the tool adds the run, tick, build, writer (mode, strict, facts), `by`, a content id and the last few events as evidence.

```bash
gruesight save-note --run <run> "a full jump rises 3 tiles; hold at least 38 frames"
gruesight replace-note --run <run> <id> "a full jump rises 3 tiles; hold at least 30 frames"
gruesight list-notes --run <run> [--all] [--json]
```

The notes are rows of the workspace database, and the file `<runs_dir>/notebook.jsonl` (`--notebook PATH` picks another: an arm namespace for A/B runs) is written from them after every note. Do not edit the file: notes are refused while it differs from the database, a deleted file is written again, and `gruesight notebook restart FILE` is how to start from empty (the old notes stay in the database). `gruesight notebook import FILE...` stores files from before notes were in the database. Notes are append-only, and a line holds at most 2 KiB besides the text. The latest entry wins, and `list-notes --all` shows the history. Notes made before 2026-12-30 may carry a claim or withdraw another; both are still read, and `list-notes --check` checks the claims. A note from another build shows `[old build]`. Blind and strict readers ignore entries written under told (or the oracle) and `by: human`.

`--notes[=planner|both]` (default off) on `act`, `session` and `autoplay` only decides whether NOTES are shown (`NOTES (yours, may be wrong) 5 of 12:`, at most 5, contradicted last, the id, a status tag and the fact; never the evidence) and whether `help` mentions them. Writing is never prompted. An autoplay invocation reads a content-addressed snapshot `<run>/autoplay/notes/<sha256>.jsonl` (filtered for the run's reader), recorded in the segment (`notes_snapshot: {n, sha256}`) and on every `decision` and `goal` event that was shown it; `export-imitation` rebuilds the NOTES from the snapshot (a run without it is left out), `fork` copies the snapshots of the segments it keeps, and replay never reads any of it. The planner may add `"note": "text"` to its reply; it is appended to the game notebook (by `planner`) and shows from the next segment.

## Export imitation pairs

```bash
gruesight export-imitation <run>... --out <dir> [--mode blind|assisted] [--game DIR] [--include-invalid]
```

Writes `<dir>/examples.jsonl` (all runs, in argument order) and `manifest.json` (runs, counts per run and source, created, schema note): one `(observation, goal, action)` pair per line for fine-tuning a policy. An autoplay run gives one example per `decision`, carrying exactly the input the policy was given (observation at decision tick minus reaction plus its labelled `lines`, deltas, last action, goal, summary, the action enum), the action it emitted (`keep` stays `keep`) and the buttons applied; invalid or errored decisions are skipped unless `--include-invalid`. An act or session run gives one example per `act` (the perception at its tick, no goal, the buttons joined `+`, its frames). `outcome` lists the game event kinds that followed, for reward weighting. Each run is replayed once; `--mode` overrides the observation mode. A run made with a config is exported only when that config has `[data_policy."<provider>/<model>"]` with `train = true` for the player's model, because some providers' terms forbid training on their output. Autoplay runs need `autoplay/config.json`, which `autoplay` writes. Schema: `schema/imitation_example.json`.

## Schema

```bash
gruesight schema    # rewrites schema/; a test fails if the committed copy is stale
```
