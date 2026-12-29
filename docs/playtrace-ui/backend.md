# playtrace backend: one data and command layer for the viewer, the server and the operator (spec 0, draft 2, 2026-11-28)

**Status (2026-12-29): partly built, work in progress.** Built in `src/api/`: the Tier 1 reads and the run timeline. `playtrace view` uses some of them; the others, the role registry and the schemas in `schema/api/` wait for `playtrace serve` and the operator role, which are not built. The text below is the design of 2026-11-28.

It is experimental and additive: no v1 output, recorded run or replay changes. Draft 2 applies a two-lens review (why-auditor; security and concurrency, §11) and adds human playtest feedback.

**Owner direction (2026-11-28):** spec it now; it may be built in parallel once agreed; it must be **one backend shared with the human UI**.

**Sources:**
- **human-ux.md** on `claude/playtrace-ui-human-spec-a8c3d6`, draft 2.7 at 8857289. It has adopted the resource names below. Cited as **hux §n**.
- **agent-ux.md** on this branch, cited as **aux §n**.
- **`playtrace/docs/run-settings-and-memory-0.md`** at 2f722c0, cited as **core §n**. It covers the run config, the study manifest, the confirmed data policy (§1.8), frames (§1.9) and the note judge (§6.4).

**Line references:** `pt:` is the playtrace repo; `~` marks an approximate line; *(inferred)* marks a deduction.

---

## 0. Summary

1. **One module, four callers.** `src/api/` in the playtrace binary holds one function per resource and action, with serde types. The callers:
   - `playtrace view`, in-process (hux §2);
   - `playtrace serve`, later (hux §4.3);
   - `playtrace mcp --role operator` (aux §3.4);
   - `playtrace api`, a debug and test surface.

   The crate is bin-only (pt:Cargo.toml has no `[lib]`). All callers are subcommands of the same binary, so a module is enough.
2. **Two tiers.**
   - **Tier 1** is what hux Phase 1 needs, and is built first: `runs.list`, `run.show`, `run.timeline`, `run.observations`, `run.group`, `study.show`, `notebook.show`, `feedback.list`.
   - **Tier 2** is what the owner asked for on top: games and adapters, models, cost, studies list, and every action. It is specified now and built after Tier 1, as each prerequisite lands (§9).
3. **The derivation rules live here,** not in any UI: deaths after the fork tick, command groups, `status == ok` inclusion, the cost source, the replay badge.
4. **Output contract:**
   - `{schema: "playtrace.api/0", ok, data | error, next_cursor?}`;
   - the three-line error codes of aux §4.3;
   - stable ids;
   - JSON Schemas generated from the Rust types;
   - untrusted strings typed as `Untrusted<String>`.
5. **The data policy (core §1.8) is enforced in the backend,** per string, keyed to the model that wrote it.
   - The owner's viewer gets visible text where `view` allows it.
   - An operator agent gets metadata only until a `share` permission exists (§10 Q1).
   - Hidden reasoning is never returned.
6. **Human playtest feedback** (`<run>/feedback.jsonl`, hux §3.4a) is readable only through owner and operator resources. Agent-side readers never return it, because it counts as told.
7. **Security:**
   - the role is fail-closed (an explicit role or nothing);
   - every path is built from validated ids and canonicalized;
   - path fields inside TOML are checked;
   - injection-safe wrapping of untrusted text for the operator LLM;
   - paid actions are owner-only;
   - local only.
8. **Concurrency:**
   - reads are lock-free over one fstat'd fd;
   - run writers take the run lock (aux G19, core);
   - replay work runs one at a time;
   - studies run under a detached supervisor holding the machine-wide relay lock. Port 4318 is fixed, so only one relay can run per machine (relay.sh:131, 137; otel/collector.yaml:8).
9. **Build:**
   - new files only; Tier 1 needs only `mod api;` from the core session;
   - the `Cmd::Api` subcommand comes with the first non-view caller;
   - actions wait for core Phase A step 5 and the run lock (§9).

---

## 1. Shape

```
src/api/mod.rs         registry: name -> (request, response, kind: read | replay-read | action | paid-action, roles, tier)
src/api/ids.rs         ids, validation, path building (never from request paths)
src/api/envelope.rs    Response<T>, ApiError {code, message, fix}, cursor, Untrusted<String>
src/api/runs.rs        runs.list, run.show
src/api/timeline.rs    run.timeline, run.observations, run.group (replay-read, cached)
src/api/studies.rs     studies.list, study.show, study.create, study.start, study.stop, study.supervise
src/api/notebook.rs    notebook.show, note.add
src/api/feedback.rs    feedback.list, feedback.add, feedback.correct, feedback.structure, feedback.interview
src/api/games.rs       games.list, game.show
src/api/models.rs      models.list
src/api/cost.rs        cost.status
src/api/policy.rs      the data-policy gate
src/api/actions.rs     run.start, frames.render, lint.run, verify.replay
src/api/cache.rs       the observation cache
```

**Calling convention.** `fn(&Ctx, Req) -> Result<Resp, ApiError>`. `Ctx` holds the role, the resolver (§2), the core sha and the clock. Functions never print; the callers render.

| caller | how | role |
|---|---|---|
| `playtrace view <path>` | in-process. `Ctx::for_target(path)` resolves the dir the owner gave, so no registry is needed (hux §2.1 takes arbitrary dirs). Responses are embedded as `<script type="application/json">` (hux §2.8) | `owner` |
| `playtrace serve` (later) | `GET /api/<name>?…` for reads; `POST` for replay-reads and actions; token, Host and Origin checks (hux §4.3); ids only, resolved through the registry | `owner` |
| `playtrace mcp --role operator` | one tool per entry whose roles include `operator`, named with `.` → `_` (`runs_list`), since Anthropic tool names allow only `[a-zA-Z0-9_-]`. Input schema = request schema. Text result = response JSON with untrusted strings wrapped (§7.5) | `operator` |
| `playtrace api --role owner\|operator <name> [json]` | request JSON as the argument or on stdin; JSON on stdout; `--text` gives three-line errors. **Without `--role` it refuses** (`not_in_role`). This is a debug and test surface, added with the first non-view caller; no human workflow depends on it | explicit |

**Role matrix.** Every registry entry declares its roles, and a test checks the matrix rather than the dispatch.

| kind | owner | operator | player and writer roles |
|---|---|---|---|
| reads | yes | yes, with the §5.3 operator gate | **never**: no tool and no CLI (`not_in_role`) |
| free actions (`run.start`, `frames.render`, `lint.run`, `verify.replay`, `study.create`, `study.stop`) | yes | yes, except `study.create` | never |
| `note.add`, `feedback.add`, `feedback.correct` | yes (the human's own words) | **no**: an agent must not write as a human | never |
| paid actions (`study.start`, `feedback.structure`, `feedback.interview`) | yes, with the cap typed in the UI or CLI | **no**: returns `needs_owner` with the exact command for the owner to run (§7.5) | never |

---

## 2. Ids, the registry and paths

**Two resolvers.**
- **For `view`:** `Ctx::for_target(dir)` accepts the one dir the owner passed, plus the files hux needs beside a study. Those are `reports/<study>.md` and the prereg doc, which must sit in the same repo as the study dir, checked by canonical path.
- **For `serve` and MCP:** the registry `$XDG_CONFIG_HOME/playtrace/roots.toml`, because a remote request must never carry a path. It lists games and studies (globs allowed):

```toml
games   = ["/path/to/sdlpop", "/path/to/mari0", "/path/to/mygame"]
studies = ["/path/to/playtrace/reports/*"]
[models]
probe = []          # extra loopback ports, e.g. ["127.0.0.1:8000"]
```

- **Trust:** registering a game is a trust decision, because actions run its adapter and renderer (`playtrace.toml` argv). A world-writable or group-writable `roots.toml` is refused.
- **Tests:** `PLAYTRACE_ROOTS=<file>` overrides the registry.

**Ids:**

| resource | id | validation |
|---|---|---|
| game | `sdlpop` | the dir basename; a single normal path component; a duplicate basename gives `ambiguous_id` (for example a worktree and its main checkout) |
| run | `sdlpop/20261125T055337Z-s0` | run-id regex `^\d{8}T\d{6}Z-s\d+[-\w]*$` (hux §4.3) |
| study | `notes-probe-2026-11-28` | a basename, a single component |
| group | `sdlpop/…-s0#17` | the index in `run.timeline`, stable for a closed run |
| notebook | `sdlpop/notebook`, `study:<study>/<file>` | `<file>` is a single component ending in `.jsonl` (the notebook.rs:92-100 component check) |
| feedback line | `sdlpop/…-s0/fb-<id>` | the `id` field (hux §3.4a) |
| model | `anthropic/claude-haiku-5-5`, `ollama/llama3.2:3b` | the data-policy key form (core §1.8) |

**Path rule.** A path is built as root + validated components, then `canonicalize` is run on the **final** file. The result must satisfy `starts_with(canonical root)`. Symlinks that resolve outside are refused; relay's `play/relay-*` links point into `runs_dir`, so they pass.
- **Responses** carry paths only relative to their game or study root, never absolute or home paths.
- **Copy commands** are relative to the game dir.

---

## 3. Tier 1 resources (hux Phase 1)

String fields marked **U** are `Untrusted<String>` (§5.4).

### 3.1 `runs.list {game, filter?, sort?, cursor?, limit?}`: hux §2.2, the game page

**Filters:** `model`, `preset`, `parent`, `since`, `live`.
**Sorts:** `id` (newest first; the default), `cost`, `deaths`, `end_tick`.

| field | rule and source |
|---|---|
| `run`, `created`, `seed`, `start`, `mode`, `strict`, `facts`, `preset`, `memory`, `who`, `parent{run, tick}` | the header (pt:src/protocol.rs:564-616); the new fields come with core §1.2 |
| `models[]` | the distinct union of `agent.jsonl` `model_request.model`, `cycle/claude.json` `modelUsage` keys, and `autoplay/config.json` `segments[].model` (pt:src/autoplay.rs:771-792) |
| `steps` | `wall.jsonl` line count |
| `end_tick` | start plus the sum of `inputs.jsonl` frames |
| `deaths`, `setbacks` | events of the standard `death` kind (through hello `event_kinds[].standard`) with `tick > parent.tick`; `setbacks` only for games that map one (a private game) |
| `cost`, `cost_src` | sum of `agent.jsonl` `cost_usd` (`otel`), else `claude.json` `total_cost_usd` (`claude.json`), else `null` (`missing`, never 0); the cycle_status `cost_of` rule (pt:scripts/stage_c/cycle_status.py) |
| `replay` | `ok` when the last line of `cycle/replay.log` starts `ok: replayed`; `failed` when the log exists and doesn't; `not_checked` otherwise |
| `checks_failed` | count of `status == fail` in `checks.json` |
| `live` | the daemon answers `ping` (pt:src/daemon.rs:145-155), or a run file changed in the last 10 s (hux §2.1) |
| `feedback_count` | lines in `feedback.jsonl` |

**Cost of a call:** headers and line counts only, with no replay and no row cache. A cache comes only if measurement shows a need.

**Pagination:** `limit` defaults to 100, with a maximum of 1,000. The reason is the operator agent's context, not the viewer, which reads every page. The numbers are guesses, to be tuned.

### 3.2 `run.show {run}`: hux §2.3, the header block

**Fields:**
- **`header`:** an allowlist of fields. `settings` is included only for known keys (`levelset`, `character`, …; hux §2.8).
- **`effective_config`:** `[{field, value, source: file|preset|default|flag|legacy-argv}]`, plus a `legacy` flag (no `config.toml`). For legacy runs, the per-call flags are parsed from the `wall.jsonl` `command` argv.
- **Hashes:** `config_sha256`, `manifest_sha256?`, `policy_sha256`, `lexicon_sha256?`.
- **Provenance:** `build`, `core`, `overrides` (core §1.8).
- **`replay`:** `{status, hashes_verified, error?{tick, message U}}`.
- **`children`**, and **`copy_commands`**: `fork --at T`, `bundle A-B --frames-every N`, `replay`.

### 3.3 `run.timeline {run, cursor?, limit?}`: hux §2.3, the strip and the list

- **`marks[]`** `{tick, kind: death|setback|place|takeoff|land|check_failed|fork|feedback, label U?}`.
- **`groups[]`** `{group, tick_from, tick_to, wall_start, wall_end, command U, agent_session, model_requests[{model, input_tokens, output_tokens, cost_usd, latency_ms}], reconstructible}`.
- **Grouping rule** (hux §2.3, L154-160):
  - with `agent.jsonl`, there is one group per `tool_call` via `acts[]`;
  - otherwise there is one group per wall line, merging `;` and `--until` lines with the same `(command, agent_session)` when the gap is under 50 ms;
  - `session` and autoplay groups are not reconstructible.
- **Page size:** 500 groups.

### 3.4 `run.observations {run}` and `run.group {run, group}`: replay-reads, hux §2.3 tabs

- **`run.observations`** returns every group's observation in one call. It does one `Run::replay_with` with all end ticks (hux §2.4), at 0.3-7.3 s per run (measured by hux). This is the call `view` makes; it avoids thousands of `run.group` calls.
- **`run.group`** returns one group in full:

| field | rule |
|---|---|
| `observation` | `{status: reconstructed\|identical\|differs\|not_reconstructible\|replay_failed\|live, text U}`. `identical` and `differs` need the core's `obs_sha256` (hux §6). The text is the `look` text at `last.tick + last.frames`, through `View::of_run`, so it is told-free and lexicon-mapped as the agent saw it |
| `notes_shown[]` | the entries with `created ≤ wall_start` that the run's reader allows (pt:src/notebook.rs:307): `{id, fact U, created, status_now, author_model?, kind?{label, correctness?, judge_model, calibrated}}`. `kind` is advisory unless `calibrated` (core §6.4) |
| `events[]` | the raw trace lines in range; `data` strings are U |
| `checks[]` | the findings whose range covers the group |
| `model_turns[]` | `{model, request_id, tokens, cost, latency, text? U, tool_calls? U, hidden_reason?}` (§5.3) |
| `feedback[]` | the feedback lines whose `tick` falls in the group (§3.7) |
| `frames[]` | `{tick, sha256?}` for existing frames; a read never renders |

### 3.5 `study.show {study}`: hux §2.6

**Fields:**
- `manifest`: the parsed `study.toml` (core §1.8) with `manifest_sha256`, or `legacy: true` with the ledger fallback;
- `prereg_path`;
- `strata[{id, ckrun, cktick}]`;
- `cells[{arm, stratum, n_planned, n_ok, invalid_by_kind{}, cost_usd, per_run[{run, values}], notes_by_kind?{pre, post}}]`;
- `results[{name, text U}]`, verbatim;
- `spend{total_usd, cap_usd, stop_at, rows_missing_cost}`;
- `state{status: planned|running|stopping|stopped|done|failed, sessions_done, sessions_total, last_row_at}`.

**Rules:**
- **Planned count:** `n_planned` comes from the plan generated beside the manifest, or from `plan.tsv` for legacy studies (relay.sh:12-16).
- **Inclusion:** `n_ok` counts rows with `status == "ok"`.
- **Values:** `per_run` values are verbatim from `probe-rows.json`. The backend never computes a statistic that a study script defines (hux §2.6).
- **Run paths:** ledger run paths resolve by basename in `runs_dir`.
- **Strata** are never pooled.

**Why Rust reads the ledger.** `view` is Rust and has to show study pages without Python. The cost is a second reader of a Python-owned format, so two checks guard it:
- `schema/api/ledger_row.json` is generated from the Rust type, and `test_relay.sh` validates each row relay.sh writes against it;
- a shared fixture test compares relay_lib `total` with Rust's `spend.total_usd` on the same ledger, so the semantics can't drift.

### 3.6 `notebook.show {notebook, all?, cursor?}`: hux §3.3 and the study snapshots

**Fields:**
- `entries[{id, fact U, by, created, evidence[{run, tick}], replaces?, retracted?, claim?, source?, author_model?, status_now, kind?}]`;
- `chains[]`;
- `snapshots[]`: the per-session pre/post ids (`notebooks/<arm>-s<seed>.kNN.pre.jsonl`, relay.sh:28-30).

**Sources:**
- `source` and `model` arrive with core §2.4.
- `kind` comes from `<notebook>.kinds.jsonl`, which is proposed for the core §6.4 judge to write: `{id, kind, correctness, judge_model, rubric_sha256, calibrated}`.

### 3.7 `feedback.list {run}`: hux §3.4a, human playtest feedback

- **Storage:** `<run>/feedback.jsonl`. It is append-only and separate from the notebook.
- **Line fields:**
  - `id`, `by: "human"`, `source` (`pause|end|later|interview`), `tick?`, `set` (the question-set version), `q` (a question id, or `question` free text for interviews);
  - `raw` U, never changed;
  - `created`;
  - `structured?{model, prompt_sha256, created, items[{issue U, place U, tick, severity, category}]}`;
  - `corrected?`, written as a later line.
- **The question set:** `playtrace/feedback/questions-v0.toml`, with ids `p1-p2`, `e1-e5` and `m1-m3`. The mirror questions `m1-m3` share their wording with the agent reflection prompt, from the same file. `playtrace prompt` (aux §4.7) reads them from there, so `surface.json` hashes cover them.

**Hard rule: feedback is told.** `by: human` makes it told (core §2.2). No agent-side reader returns it, in any role, preset or transport:
- not `act`, `notes`, `recap` or reflect;
- not the MCP player tools;
- not the autoplay planner.

Two tests enforce this:
- in the core: a run with `feedback.jsonl` gives byte-identical `act`/`notes`/`recap` output with and without the file;
- in the api: player and writer roles get `not_in_role` (§1).

---

## 4. Tier 2 resources

### 4.1 `games.list`, `game.show {game}` (hux §3.1a)

**Fields:** `game`, `adapter` (the argv[0] basename only), `sdk{lang, vendored}`, `has_renderer`, `has_audio`, `has_layout`, `protocol` and `game_version` (from the newest header), `runs_count`, `lint{status: ok|failed|not_checked, failed_count, at, core_sha}`.
- **Lint is never run by a read;** the field comes from `lint.run`'s cache.
- **Never returned:** argv, `[settings]` values, renderer argv.

### 4.2 `studies.list`

Each registered study, with `state` and `spend` from §3.5.

### 4.3 `models.list {detect?: bool}` (hux §3.1b)

| part | fields | sources |
|---|---|---|
| `configured[]` | `{id, provider, where: cloud\|local, from[], data_policy?{view, store, train}, key_present?}` | run configs' `[who]` and `[data_policy]` (core §1.8); `plugins/players.toml` and `[judges.*]` `model` fields; `model:` in player agent files (pt:players/claude/.claude/agents/*.md). `key_present` only says whether a named env var is set (`OPENROUTER_API_KEY`, `OLLAMA_HOST`, `SYSTEMONE_URL`). **Values are never read.** `from[]` names the file kind, not its contents |
| `used[]` | `{model, runs, last_used}` | the §3.1 `models[]` union; **built first** |
| `detected[]` | `{server, endpoint, version U?, models[{id U, digest?, quantization?, size_bytes?, loaded}], probed_at}` | only with `detect: true` (§4.3.1). Ollama is built first; the others when the owner uses them |
| `hf_cache[]` | `{repo_id U, repo_type, size_on_disk, revisions}` | `hf cache ls --format json` when `hf` is on PATH ([HF CLI](https://huggingface.co/docs/huggingface_hub/package_reference/cli)). `hf cache verify` is never run, because it contacts the Hub ([manage cache](https://huggingface.co/docs/huggingface_hub/guides/manage-cache)) |

**Detection is on request only.** hux §3.1b already rules out network calls from a static page, and probing ports should never happen by surprise.

#### 4.3.1 Detection rules (read-only; never downloads)

- **What it may touch:**
  - `127.0.0.1` literal only, never `localhost`;
  - GET only, with no auth headers and no redirects followed;
  - never a generate, chat, pull or load endpoint.
- **Limits:**
  - a 300 ms connect timeout and a 1 s total deadline per server, so a server that trickles bytes can't hang the call;
  - a 64 KB response cap, enforced while streaming (`take`);
  - the numbers are guesses.
- **`OLLAMA_HOST`:**
  - it is parsed with a URL parser;
  - it is used only if the host is a loopback IP literal with no userinfo;
  - otherwise it is skipped with a warning.
- **Identification and trust:**
  - a server is identified by an exact JSON shape (another service may sit on 8080), and extra fields are ignored;
  - ids and version strings are U;
  - llama-server's `model_path` is reduced to its basename.

| server | port | identify | list | docs |
|---|---|---|---|---|
| Ollama | 11434 or a loopback `OLLAMA_HOST` | `GET /api/version` → `{version}` | `GET /api/tags` → `models[{name, digest, size, details{format, family, parameter_size, quantization_level}}]`; `GET /api/ps` → loaded models (`expires_at`, `size_vram`) | [api.md](https://github.com/ollama/ollama/blob/main/docs/api.md), [FAQ](https://docs.ollama.com/faq) |
| LM Studio | 1234 | the shape of `GET /api/v1/models` | `architecture`, `quantization{name, bits_per_weight}`, `size_bytes`, `max_context_length`; loaded means `loaded_instances` is non-empty (v1 has no `state`; legacy `/api/v0/models` does) | [list](https://lmstudio.ai/docs/developer/rest/list), [v0](https://lmstudio.ai/docs/developer/rest/endpoints) |
| llama-server | 9931 and 8080. The README says the default is 9931 and 8080 appears in its Docker examples, so both are probed. **UNVERIFIED** | `GET /health` → `{"status":"ok"}`, then `GET /props` | `GET /v1/models`: `id`, `meta{n_params, size, n_ctx_train}` | [server README](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md) |
| mlx_lm.server | 8080 | **weak:** an OpenAI-shaped `/v1/models` with `{id, created}` only and a 404 on `/health`. Shown as "OpenAI-compatible server (mlx_lm?)" | the same | [SERVER.md](https://github.com/ml-explore/mlx-lm/blob/main/mlx_lm/SERVER.md) |

`roots.toml [models] probe` adds ports. vLLM is not probed by default, because its defaults are unverified.

### 4.4 `cost.status {study?}`

**Fields:** per study, `{total_usd, cap_usd, stop_at, remaining_usd, rows_missing_cost, sessions_over_ceiling}`, plus totals for today and the last 7 days across registered studies.

**Sources:** the ledger `cost` (relay_lib `total`) and §3.1's cost rule.

**No screen yet.** This is for the operator and for a future budget badge; study spend alone is in `study.show`.

### 4.5 Later

- `forks.list {run}` (hux §3.2);
- `report.show {game}` and `report.write` (hux §3.4);
- `issues.recheck` (hux §3.5, after a core command exists).

---

## 5. Output contract

### 5.1 Envelope

```json
{"schema": "playtrace.api/0", "name": "runs.list", "ok": true, "data": {"rows": []}, "next_cursor": null, "warnings": []}
```
```json
{"schema": "playtrace.api/0", "name": "run.group", "ok": false,
 "error": {"code": "not_found", "message": "no run sdlpop/20261125T055337Z-s9", "fix": "list runs with runs.list {\"game\": \"sdlpop\"}"}}
```

**Text form:** the three lines of aux §4.3. For actions, the middle line reads `nothing changed`, or names what changed.

**Exit codes:** 0 ok; 2 for any error the caller can fix; 1 for internal errors.

### 5.2 Error codes

| code | when |
|---|---|
| `usage` | bad JSON, an unknown field, a wrong type, a stale cursor ("restart the listing"), or out-of-bounds ticks |
| `not_found`, `ambiguous_id` | §2 |
| `not_in_role` | §1 role matrix |
| `needs_owner` | an operator tried a paid or human-voice action; `fix` holds the exact command for the owner |
| `path_outside_root` | a path field in TOML, or a resolved file, falls outside its root |
| `config_invalid` | the core's TOML parser failed (path and line in the message) |
| `cap_required`, `cap_mismatch` | paid actions |
| `policy_forbids_store` | `feedback.structure` or `feedback.interview` with a model whose policy lacks `store` |
| `busy` | another relay, replay or render is running |
| `run_live` | a write or render on a live run |
| `no_renderer` | the game has no `[renderer] frames` |
| `replay_failed` | replay-reads; the message gives the tick |
| `internal` | a bug; the message carries no paths |

Data-policy hiding is never an error: it is `hidden_reason`, so pages still render.

### 5.3 The data-policy gate (core §1.8)

**Superseded, 2026-12-29:** the owner removed `view` and `store`. Model-written text goes to the owner and the operator alike, labelled with its author (`src/api/author.rs`). Only `train` is left (`docs/run-settings-and-memory-0.md`). The rest of this section is the plan as it was.

`policy::visible(role, author_model, run_policy) -> Visible`.
- It is called **once per model-written string**, keyed to the model that wrote it. That means model turns and tool calls, plus note `fact`s and every other model-authored field listed below, not the reader's model.
- A test walks the generated schemas and fails if any U field has no author mapping.

**For the owner,** where the human views locally:
- text is returned when the author's policy has `view = true`. Text exists only if it was stored, and absence reads `hidden_reason: "not stored"`;
- legacy runs with no recorded policy use core §1.8's defaults for the provider (closed models: `view` yes);
- an unknown author model, as with old notes without a `model`, is shown and labelled `author unknown`, since the owner's notebook job (hux O3) needs it.

**For the operator agent:**
- **metadata only** for model-written text (model turns, tool calls, notes): `hidden_reason: "operator: no share permission"`;
- observation text is returned with any NOTES block replaced by `NOTES: N entries (hidden for operator)`;
- reports and study results are files the owner or scripts wrote. They are returned, as U.

The reason: core §1.8 defines `view` as "may be shown in the local viewer". An LLM operator may run on another provider, and an MCP server can't verify the client's model. See §10 Q1.

**Never returned:** hidden reasoning (`"reasoning not returned by provider"`).

**Always returned:** tokens, cost and latency (metadata). `policy_sha256` is in `run.show`, and the view footer prints it (hux §2.3a).

### 5.4 Untrusted strings

Commands, note facts, feedback `raw`, judge defects, model turns, observation and event text, detected model ids, and report and result text are `Untrusted<String>`.
- The type serializes as a plain string and adds `"x-playtrace-untrusted": true` to its schema (schemars, already a dependency).
- A test checks that every U field in §3 and §4 has the type.
- **The static page:** gains nothing from the type, since it already uses `textContent` (hux §2.8).
- **The operator:** the type drives the wrapping in §7.5.

### 5.5 Pagination, ids, versioning

- **Pagination:**
  - which lists page: `runs.list`, `studies.list`, `run.timeline`, `notebook.show`;
  - the cursor is opaque base64 of (sort key, last id); ties are broken by id.
- **Schemas:**
  - `playtrace schema` (pt:src/main.rs:1165) also writes `schema/api/<name>.{request,response}.json`;
  - a `committed_schema_is_current`-style test (tests/cli.rs:211) keeps them in sync;
  - they double as the MCP input schemas.
- **Versioning:**
  - `playtrace.api/0` changes are additive only;
  - a removal or a type change makes `/1`;
  - PROTOCOL.md gets an Experimental row for the api and its schemas.

---

## 6. Actions

Every action:
- validates before writing;
- spawns only through `std::process::Command::arg`;
- says what changed.

**Path fields inside TOML** (`[memory] notebook`, `[lexicon] file`, `game`, arm `config` paths) must be:
- relative;
- free of `..` components;
- inside `runs_dir` or the study dir, judged by canonical form.

`game` must be a registered id. Otherwise the action fails with `path_outside_root`.

This guards against pt:src/settings.rs:71, where `runs_dir.join(p)` lets an absolute `p` escape. That is reported to the core in §10.

| action | request | does | guards |
|---|---|---|---|
| `run.start` | `{game, config_toml}` | parses the TOML with the core's run-config type; writes it to `$XDG_CACHE_HOME/playtrace/api/configs/<sha256>.toml`; runs `playtrace new <game> --config <file>`. The core copies the config into the run as `config.toml`, with its hash (core §1.8). Returns `{run, config_sha256, settings_line}` | free; owner or operator; `config_invalid`; never raw flags (owner) |
| `study.create` | `{name, manifest_toml, arms{file: toml}}` | validates the manifest, the arm configs and every path field; writes a new dir under the first `studies` root; generates the plan | owner only; `busy` is not checked (creating is free) |
| `study.start` | `{study, confirm_cap_usd}` | checks the machine relay lock **before** anything else, and returns `busy` if it is taken; spawns the supervisor (§8.2) detached; returns `{study, state: running}` | **paid, owner only.** `confirm_cap_usd` must equal the manifest's `cap_usd`. The UI or CLI makes the human type it, so it guards against typos. For an operator: `needs_owner`, with the command (§7.5) |
| `study.stop` | `{study}` | SIGTERM to the supervisor's process group; reports `stopping`; never sends SIGKILL. relay.sh's cleanup trap stops the daemon, and the next start skips sessions already in the ledger | owner or operator; checks the recorded pgid (§8.2) |
| `frames.render` | `{run, ticks[] \| every}` | the renderer contract (pt:src/render.rs:46-60) into `<runs_dir>/.frames/<run-id>/` (core §1.9); returns `[{tick, sha256}]` | **at most 200 ticks** a call, sorted and deduped, each ≤ `end_tick`; `every ≥ 1 s` of ticks; a 120 s timeout, then kill; the run lock; `run_live`; refused under player roles (core §1.9); one replay or render at a time |
| `lint.run` | `{game, stress?}` | `playtrace lint <game> --json` (aux §4.10); caches the result for `game.show` | needs `lint --json`; runs adapter code, which is trusted by registration (§2) |
| `verify.replay` | `{run}` | `playtrace replay <run>`; writes `cycle/replay.log` (atomic rename) | one replay at a time; reads only |
| `note.add` | `{notebook, text}` | `playtrace note … --by human -- "<text>"`; `--by human` is fixed by the backend | owner only; the notebook is a registered id; the text has no NUL, and newlines become spaces; the 2,048-byte line cap (pt:src/notebook.rs:21) |
| `feedback.add` | `{run, tick?, set, q, text}` | appends one line (CLI `playtrace feedback RUN [--at T]`, hux §3.4a) | owner only; `tick ≤ end_tick`; `q` from the question set |
| `feedback.correct` | `{run, id, fields}` | appends a correction line; `raw` is never changed | owner only |
| `feedback.structure` | `{run}` | an LLM turns `raw` into `structured` items (advisory) | **paid, owner only**; the structurer model's policy must allow `store` (`policy_forbids_store`) |
| `feedback.interview` | `{run}` | an LLM asks 3-5 follow-ups grounded in this run's events; each answer becomes a `feedback.jsonl` line with `source: interview`, `question`, `model`, `prompt_sha256`, and `tick` set to the event tick it was grounded on (hux §3.4a) | **paid, owner only**; `store` is required; **the context is restricted** to that run's events, its derived summary and the human's answers. No agent runs, notes, reflections, report issues or judge output. The viewer only *suggests* an interview (a death cluster of 3 or more at one place, a `stuck`/`dead_walk` hit, or a still-occurring regression); nothing starts on its own |

`study.supervise` is internal (§8.2). It is registered for the test only, and no role may call it.

---

## 7. Security

1. **Local only.**
   - The CLI and MCP (stdio) are local processes.
   - The server binds `127.0.0.1` with a per-launch token and hux §4.3's Host, Origin and Sec-Fetch checks.
   - Detection talks to loopback only.
2. **Fail-closed roles.**
   - `api` without `--role` refuses. A player and writer role refuses outright, whatever flag is given, when `PLAYTRACE_ROLE` names one.
   - **The real boundary is outside the binary:** the relay wrapper allows only `act`/`note`/`notes` (pt:scripts/stage_c/relay_wrap.py:16), the allow rule is `Bash(playtrace:*)` on the wrapper stub, and a player MCP server never lists api tools (core §1.4).
   - A player with Bash could clear an env var. The binary check is defence in depth. A test runs `api` under `env -i` and expects a refusal.
3. **No secrets in output:**
   - only allowlisted config keys;
   - no plugin or renderer argv;
   - env var names with presence only;
   - endpoints as `127.0.0.1:port`;
   - `model_path` as a basename;
   - no absolute or home paths;
   - no renderer stderr;
   - `.env` is never opened.

   A test plants marker strings in paths, argv and env values and greps every response.
4. **Paths:** §2's path rule plus §6's TOML path-field rule.
5. **Prompt injection into the operator LLM.** Game text, notes, feedback and model output can contain instructions, and a schema flag is invisible to a model. So the operator MCP server:
   - **wraps every U string** in its text result as `<<untrusted source=<kind> id=<id>>>…<</untrusted>>`, with any delimiter inside the text escaped. The rule is stated in the server's `instructions` and in each tool description;
   - **truncates U strings to 500 characters in lists.** A targeted read (`run.group`, `notebook.show`) returns them in full, still wrapped;
   - **never returns U text in an action's response;**
   - **has no paid or human-voice actions.** Those return `needs_owner` with the exact command. An injected "call study.start" therefore can't spend money, and the owner decides in chat (aux §3.4);
   - **logs every operator action** with its arguments to `$XDG_STATE_HOME/playtrace/operator.log`.
6. **Spawning:**
   - `Command::arg` only;
   - TOML is parsed by the core's types before anything is written;
   - a written `supervisor.json` and cache files use atomic rename.

---

## 8. Concurrency

### 8.1 Runs

- **Reads take no lock.** Each file is opened once and `fstat` is called on that fd. Only that fd is read, up to the fstat length, and a trailing partial line is ignored. That is correct for the append-only JSONL files.
  - `trace.jsonl` is the exception: `check` rewrites it with tmp plus rename (pt:src/check.rs:258-283). A reader holding the old fd sees a consistent old file; a changed inode means a full re-read.
- **Writers to a run take the run lock**, aux G19: an exclusive `flock` on the open `inputs.jsonl`, held from resume to record. The core owns it (run.rs). `frames.render`, and every later backend writer, take the same lock.
- **Replay work runs one at a time:** `run.observations`, a cache-miss `run.group`, `verify.replay` and `frames.render` share an in-process semaphore, matching hux §4.3's global limit of 1. Two processes may each replay once, which is harmless, because replay only reads.
- **The observation cache:**
  - location: `$XDG_CACHE_HOME/playtrace/api/obs/`;
  - key: the run, `(inode, size, mtime_ns)` of `inputs.jsonl` and `trace.jsonl`, and the core sha;
  - writes use atomic rename;
  - live runs are skipped;
  - it is safe to delete.

### 8.2 A long-running study

`study.start` spawns `playtrace api --role owner study.supervise {study}`, detached with `process_group(0)` (`setsid` via `pre_exec`; macOS has no `setsid(1)`) and its stdio sent to `<study>/supervisor.log`. The supervisor:
1. takes a non-blocking `flock` on `$XDG_STATE_HOME/playtrace/relay.lock`, or exits with `busy`. One relay per machine is required, because OTLP port 4318 is fixed (relay.sh:131, 137; otel/collector.yaml:8);
2. writes `<study>/supervisor.json` `{pid, pgid, started, binary_sha256, manifest_sha256}` by atomic rename;
3. runs relay.sh on the manifest as a child and waits;
4. writes the final status (`done`, `stopped`, `failed: exit N`), using relay.sh's exit codes (relay.sh:21-22: 0 done or cap, 2 setup, 3 wrong model, 4 over ceiling or cost unknown, 5 binary changed).

**Liveness:**
- **Check:** `study.show` tries the relay lock without blocking. Success means no supervisor is alive, which also covers a crash. This avoids `kill(pid, 0)` and pid reuse.
- **Stop:** `study.stop` signals `-pgid` only when `pgid == pid`, `pgid != getpgrp()`, and the lock is held. The UI and the operator poll `study.show`; there is no push channel.

---

## 9. Build plan, in parallel with core and connectors

**Ownership:**
- **core:** `main.rs`, `run.rs`, `settings.rs`, the header, the run-config and manifest types, notebook fields, `lint.rs`, `render.rs`, the run lock.
- **connectors:** `src/mcp*` and `playtrace play`.
- **human-UX:** `src/view.rs`, `ui/`, the server.
- **backend:** `src/api/*`, its fixtures and `schema/api/`.

| step | what | touches | depends on | can start |
|---|---|---|---|---|
| B0 | `mod api;` (1 line) | main.rs | **the core session adds it**, beside Phase A | now |
| B1 | ids, envelope, `Untrusted`, errors, the policy gate, roles; **Tier 1 reads** `runs.list`, `run.show`, `study.show` (ledger fallback first), `notebook.show`, `feedback.list`; schemas; role-matrix, secret-marker and schema tests | new files | B0. New header fields come through `RunSettings::of` once it exists (`serde(default)` until then) | now, against fixtures copied from one Mari0, one SDLPoP and one private-game run plus the notes-probe ledger. Derived counts must match hux's hand counts (sdlpop 54 runs, mari0 515) |
| B2 | `run.timeline`, `run.observations`, `run.group`, the observation cache, the semaphore | new files | B1 and the existing `Run::replay_with` | after B1 |
| B3 | **hux Phase 1:** `playtrace view` on B1 and B2 | view.rs (human-UX) | B1, B2 | game and study pages alongside B2 |
| B4 | **Tier 2 reads:** `models.list` (`used` first, then configured, then Ollama detection), `games.list/show`, `studies.list`, `cost.status` | new files | B1 | after B1, in parallel with B2 |
| B5 | `Cmd::Api` (about 5 lines) and the free actions (`run.start`, `verify.replay`, `frames.render`, `lint.run`, `note.add`, `feedback.add/correct`) | main.rs (core adds it); new files | core Phase A step 5 (the run-config type), `lint --json`, core §1.9 `.frames/`, **the run lock** (G19), and the `settings.rs:71` fix | after those |
| B6 | `study.create/start/stop/supervise`; paid `feedback.structure/interview` | new files | the core manifest (§1.8) and relay.sh reading it | after the manifest |
| B7 | the operator MCP role (wrapping, truncation, `needs_owner`, log) and `playtrace serve` | connectors' and human-UX's files | B1-B6 | after the aux MVP |

---

## 10. Questions for the owner, and notes for other sessions

**Owner (each with a recommendation):**
1. **Should an operator agent ever read model-written text** (turns, notes)? Today `view` means the local viewer only (core §1.8).
   - **Recommendation:** not now. Operators get metadata only, as §5.3 says. If you want it, add a fourth permission, `share`, per model, so another provider's agent can't read output you only cleared for your own eyes.
2. **Paid actions from the operator:** is "the operator never starts paid work; it hands you the command" the rule?
   - **Recommendation:** yes. It is the only defence that holds against prompt injection, and it matches your OK-before-spend rule.

**Decided here** (reasons in the sections):
- a module, not a lib split; the `api` CLI is debug only (§1);
- two resolvers, with `roots.toml` for serve and MCP (§2);
- Tier 1 first (§0);
- Rust reads the ledger, checked two ways (§3.5);
- detection on request only, and Ollama first (§4.3);
- the policy gate keyed per author (§5.3);
- the supervisor plus the relay lock (§8.2);
- the cap typed by the human (§6).

**For the core session:**
- **A bug:** pt:src/settings.rs:71, where `runs_dir.join(p)` accepts an absolute or `..` notebook path. Validate relative-and-inside at config parse (§6). The lexicon file path needs the same check.
- **One line:** `mod api;` (B0), now.
- **Feedback in core tests:** add a test that `feedback.jsonl` never changes `act`/`notes`/`recap` output (§3.7).
- **For the judge:** `<notebook>.kinds.jsonl` is proposed as the core §6.4 judge's output (§3.6).

**For the human-UX session:** draft 2 adds `run.observations` for `view`, `feedback.*`, and `needs_owner`, and changes the gate so the owner sees `view`-allowed text without a `store` check. The other names are unchanged.

**For the connectors session:** the operator role's wrapping, truncation, `needs_owner` and log (§7.5) are part of B7.

---

## 11. Review log

**Draft 1** (e603d8e) was reviewed by a why-auditor and by a security and concurrency lens.

**Applied:**
- fail-closed roles;
- validation of notebook `<file>` ids and TOML path fields (and the settings.rs:71 bug);
- the `frames.render` cap and timeout;
- the `note.add` cap;
- the policy gate per author, with a schema test;
- the operator's injection wrapping, `needs_owner` and log;
- fd and inode-safe reads and cache keys;
- supervisor liveness by lock and pgid checks;
- detection deadlines, the streaming cap and `OLLAMA_HOST` parsing;
- the adapter-trust note on registration;
- Tier 1 / Tier 2;
- `view` resolving arbitrary dirs;
- `run.observations`;
- the gate reconciled with hux (`view` only);
- `.configs` in the game repo replaced by a cache file;
- `Untrusted<String>` with a test;
- the ledger rationale plus a shared total test;
- port 4318 verified;
- the registry test replaced by a role matrix;
- numbers marked as guesses;
- the counts fixed;
- hux repinned to 2.7;
- the inline-manifest start split into `study.create` (free) and `study.start` (paid).

**Not applied:**
- "build no Tier 2": the owner asked for those resources, so they stay specified and are ordered after Tier 1;
- "drop the supervisor until asked": the owner asked for study start from the UI or operator.
