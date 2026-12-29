# playtrace agent UX: one contract for every agent-facing surface (spec 0, draft 3, 2026-11-28)

**Status (2026-12-29): partly built.** Built: the player's tools over MCP and in the built-in tool loop, errors, help and the surface record. Not built: the operator role (§4.9), `expect_tick` and `frame`. The text below is the design of 2026-11-28; where it differs, the code and `PROTOCOL.md` are right.

Draft 2 applies a five-lens review (§9). Draft 3 applies the owner's answers (§7): `frame` (§3.5) and the data policy (§3.6). Everything here is experimental and additive: v1 (`v1-freeze`) output, recorded runs and replay are unchanged unless stated, and every exception is named.

**Scope.** This spec defines what each kind of agent sees, which tools it gets, what it must never see, and the shapes of tool inputs, outputs and errors. Three transports must meet it:
1. the Bash CLI under the relay (today);
2. the stdio MCP server `playtrace mcp`;
3. the API tool loop `playtrace play`.

The connectors session builds 2 and 3.

**It does not restate:**
- run settings, presets, `PLAYTRACE_RUN`, the reading rule, reflection or the lexicon. These are in the core spec, `playtrace/docs/run-settings-and-memory-0.md` (draft 2, f6fb288), cited as **core §n**;
- the screen format, in `playtrace/docs/view-platformer-1.md` (not published), cited as **view §n**;
- the human UI, in the sibling spec in `docs/playtrace-ui/` (no file yet). §4.9 says which backend both must use.

**Non-goal:** score compatibility with external benchmarks (BALROG, TALES, TextArena). `act(command) → text` already has the shape of TextArena's `step(action: str)`. A Gym-style export wrapper stays in core §7.

**References.** `pt:` is the playtrace repo at f6fb288. `~` marks an approximate line. *(inferred)* marks a deduction from code that wasn't observed at run time. *(subagent grep)* marks a none-found claim that wasn't re-run here.

---

## 0. Summary

1. **One contract, three transports.** A role's tools have the same names, grammar and success text whether the agent types `playtrace act …`, calls MCP `act`, or calls it through the API loop.
   - **Machine fields go on a side channel** the model never reads: MCP `_meta`, the daemon response, or an `--envelope` file. Putting them in `structuredContent` would change what the model reads, depending on the client.
2. **Roles are pinned at launch, never chosen by the agent.**
   - The server starts with one run and one role.
   - The wrapper or server sets `PLAYTRACE_ROLE`, and the agent never sets it.
   - Under a role the binary prints no paths.
3. **Every `act` outcome is explicit.**
   - On error, the text says whether anything ran and gives the tick.
   - The side channel always carries `tick_before`, `tick_after`, `ran` and `of`.
4. **`act` is never retried.**
   - Connectors run one `act` at a time; a concurrent call gets `act_busy` and nothing runs.
   - They never resend after a lost result. Instead they report `result_lost` with the current tick.
   - The model-facing `expect_tick` precondition is designed, but it waits for a run lock on the replay path (§4.4).
5. **Errors are written for the model:** a code, what failed, whether anything ran (with the tick), and a `fix:` line. The valid values are listed.
6. **Everything the model reads is recorded and hashed, per field, in `surface.json`.** That covers:
   - the system prompt and the session prompt;
   - the tool definitions under the names the client actually shows;
   - the help text;
   - the MCP `instructions` string;
   - the client version, the model, the flags and the profile.

   A study fixes the transport and the hashes before it starts.
7. **The first memory study keeps today's relay prompt byte for byte.** The new role templates apply to later studies only.
8. **Observation size caps are deferred:** a recorded, pre-registered setting, set from measured sizes. A cap on notes changes the memory treatment itself.
9. **`frame`** (a PNG at tick T, from replay) is a debug tool for the operator, the adapter author and the viewer. It is never given to a player. Transcript access follows a per-model data policy (`view`/`store`/`train`), pending the owner's confirmation; until then it is all off (§3.5, §3.6).
10. **The operator role and the human UI share one backend.**
   - The core gets run-level `--json` commands.
   - Study orchestration stays in a script with `--json`.
   - None of it exists today. It comes after the MCP MVP.
11. **The MVP with the MCP connector** is §6: role-pinned tools, the side-channel envelope, error codes, no retries and no concurrent acts, no paths, role help, `playtrace prompt`, `surface.json`, isolation checked per transport, and tests.

---

## 1. Standards found, and what we reuse

The table covers what drove a decision. Short quotes are omitted; every row has its URL.

| Standard (source) | Evidence | Decision here |
|---|---|---|
| Few consolidated tools with no overlap, and detailed descriptions saying what, when and when not. Description edits gave large gains ([Anthropic, writing tools](https://www.anthropic.com/engineering/writing-tools-for-agents); [define tools](https://platform.claude.com/docs/en/agents-and-tools/tool-use/define-tools)) | claim, plus internal evals | 3 player tools; no per-button tools; descriptions written out and hashed (§4.2) |
| High-signal names, not opaque ids; concise output (same) | internal evidence | ids are shown next to text; no paths or uuids |
| Cap and paginate large outputs, and say how to narrow them. Claude Code warns above 10k tokens per tool result and caps at 25k ([Claude Code MCP](https://code.claude.com/docs/en/mcp.md)) | verified default | one act result is about 0.2-0.4k tokens, far below the cap. The real cost is history (§4.6). `offset`/`limit` on operator report reads |
| MCP cursors page only list calls ([pagination](https://modelcontextprotocol.io/specification/2025-06-18/server/utilities/pagination)) | spec | own `offset`/`limit` parameters where needed |
| Tool errors the model can fix go in-band (`isError`); in 2025-11-25, input validation counts as a tool error ([MCP tools](https://modelcontextprotocol.io/specification/2025-11-25/server/tools)) | spec | every failure is `isError` with a code and a fix line; the server validates even if the client did |
| `structuredContent` SHOULD also be sent as JSON text (same); Claude Code issue reports describe it showing only one of the two blocks | spec; issues **unverified** | **no `structuredContent` on player tools**: the envelope rides in `_meta` (§4.3) |
| Strict tool schemas reject `minimum`, `maximum`, `minLength` and `maxLength` (Anthropic structured-outputs docs, via review) | docs | wire schemas use only supported keywords; limits are stated in descriptions and enforced by the server |
| Don't name a parameter "reasoning"; forced `tool_choice` is unsupported on current Sonnet (define tools) | docs | no thought field anywhere (also the owner's no-hidden-reasoning rule); no lmgame `<think>` format |
| Poka-yoke the interface ([Building effective agents](https://www.anthropic.com/engineering/building-effective-agents)) | claim | run pinned at launch, typed note fields, no shell on MCP or API |
| Memory tool: fixed vocabulary, specified error strings, "assume interruption" ([memory tool](https://platform.claude.com/docs/en/agents-and-tools/tool-use/memory-tool)) | docs | `note`/`notes` keep a fixed vocabulary and specified errors; context resets are a recorded connector setting |
| Game harnesses send text state each step plus the last action's result; BALROG keeps 16 turns of history; lmgame shows the remaining budget (lmgame-Bench [arXiv 2505.15146](https://arxiv.org/abs/2505.15146); BALROG [arXiv 2411.13543](https://arxiv.org/html/2411.13543)) | papers | ours already does this; the budget line is deferred as a setting (§7) |
| BALROG answers an invalid action with "invalid" and runs a fallback action | paper | refuse and run nothing |
| Harness modules can lower scores (lmgame: memory took Claude 3.7 from 114.2 to 107.1 on 2048); Pokémon runs were called not comparable because their help differed ([LessWrong](https://www.lesswrong.com/posts/7mqp8uRnnPdbBzJZE/is-gemini-now-better-than-claude-at-pokemon)) | paper; commentary | every help channel is a recorded setting (core §1.2); the surface is hashed (§4.7) |
| Claude/Gemini Plays Pokémon: button arrays, a sectioned knowledge base, summary-as-first-message resets, a critic ([write-up](https://michaelyliu6.github.io/posts/claude-plays-pokemon); [operator page](https://rentry.org/gpp-about-20250612)) | **secondary, unaudited** | `;` batches are the button array; no critic (it is help) |
| TextArena `make/reset/get_observation/step(str)/close` and TALES: in-process Python, no ticks, no roles ([TextArena](https://github.com/LeonGuertler/TextArena), [TALES](https://arxiv.org/abs/2504.14128)); no maintained game MCP server found | README; shallow search | build our own MCP surface; `act` stays shape-compatible with `step(str)` |
| GitHub MCP toolsets and `--read-only`, Playwright MCP `--caps`, `gh --json`, [clig.dev](https://clig.dev/) | docs | one toolset per role, fixed at launch; `--json` on operator commands; JSON to stdout, diagnostics to stderr |
| Inspect AI `EvalLog` and `inspect view` ([eval logs](https://inspect.aisi.org.uk/eval-logs.html)) | docs | checked and not adopted: it has a Python-only writer and no tool-definition or surface-hash field. It could replace a read-only report viewer later (§4.9) |
| HTTP `If-Match`/412 (RFC 9110); MCP has no standard idempotency field (forum posts) | own knowledge; forum | `expect_tick` is a 412-style input parameter (§4.4) |
| RFC 9457 problem details | not fetched | not adopted: no HTTP status here, and `fix` is the model-specific part |

**Unverified:**
- the Pokémon harness details, which come from third parties;
- whether the Gemini runs kept persistent notes;
- the internals of CRADLE and GamingAgent;
- BALROG's action parsing;
- how Claude Code renders `structuredContent`.

**New here:**
- explicit ran/tick on every act;
- one hash over the whole model-visible surface;
- a channel-gated notebook with evidence ticks (core §2).

---

## 2. Principles

1. **Same success text everywhere.** For the same run and settings, a successful `act` result is byte-identical across the CLI, MCP and API paths.
   - Error text is identical across MCP, API and CLI on new-settings runs (§4.3).
   - Machine fields never enter the model's text.
2. **Pinned, not chosen.**
   - These are fixed at start (§4.8): run, game, role, notebook, settings, model, prompt, budget and caps.
   - The agent never types a path, a run or a flag.
   - On Bash a stray one is dropped, as core §1.4 says, which is wrapper behaviour. On MCP and API the schema has no field for it.
3. **Say what ran.** A batch is parsed in full before anything runs, as today (pt:src/main.rs:1104-1113).
4. **One `act` at a time, never retried.** §4.4.
5. **Errors name the fix and never a path.**
6. **Record and hash everything the model reads.**
7. **No reasoning capture, and transcript access by data policy.**
   - No tool has a thought field, and hidden reasoning is never extracted under any policy.
   - Whether one role, or the operator, may read another model's transcript text is set by a **per-model data policy** in the run config (§3.6), pending the owner's confirmation. Until it is confirmed, every flag is off, which is today's rule: metadata only (cost, turns, counts).
8. **Additive.**
   - Changes to model-visible text apply only when `PLAYTRACE_ROLE` is set, or on runs with core §1.2's new fields; each case is named.
   - A human running the CLI sees today's bytes.
   - Daemon wire changes are allowed, because the daemon is Experimental (PROTOCOL.md stability table, ~L389-406).

---

## 3. Roles

A role is a **toolset plus a prompt template plus `PLAYTRACE_ROLE`**, set when the session launches:
- `playtrace mcp --run R --role <role>`;
- `playtrace play --run R --role <role>`;
- the relay wrapper, which exports `PLAYTRACE_ROLE=player`.

A tool outside the role is not listed on MCP or API. On Bash it is refused with the existing message (pt:scripts/stage_c/relay_wrap.py:16).

### 3.1 Player

**Variants are run settings, not roles.** The tools stay the same; only the observation differs (core §1.5 presets):

| variant | preset | the observation adds |
|---|---|---|
| blind | `play`, `read`, `learn`, `learn-free` | EXPERIENCE; NOTES when memory read is on (`read`/`learn`, including an empty notebook) |
| told | `teach` | told hints and human notes. Not learning (core §1.5) |
| assisted | `assisted` | `[assisted]` debug lines (SDLPoP adapter.c:512-526) |

**Tools:**
- `act`;
- `notes` when memory read is on;
- `note` when memory write is `free` or `reflect-self`.

Under `reflect-self`, `note` is listed from the start, so the tool list never changes. During play the core refuses it: a note on a reflect run is accepted only on a closed run and with `at` (core §4.1). The refusal reaches the model as `note_later`.

**Never sees:**
- any path (run dir, notebook, binary, study dir), the cwd, or environment variables. The session's cwd must not contain the game's name, because Claude Code shows the model its working directory;
- the game's real name under a lexicon (core §3). The leak check (core §3.5) must also scan `help`, every error text, the tool descriptions and the MCP `instructions` string;
- its preset, arm or study, or that other arms exist;
- cost in dollars;
- the owner's user config, hooks, MCP servers or advisor (pt:reports/audit-2026-11-28.md:56-65 (not published));
- adapter stderr or adapter error chains (§4.5);
- told or hint lines on blind runs, including inside `help`. `help` prints `facts::preamble` (pt:src/main.rs:1052-1057), so it must go through the same filter;
- other runs;
- `frame` or any image (§3.5);
- human playtest feedback (`<run>/feedback.jsonl`, `by: human`, which counts as told; backend.md §3.7);
- any other session's transcript, whatever the data policy says (§3.6).

### 3.2 Note writer and reflection

Who writes is the memory-write setting (core §1.2).

| writer | when | tools | sees | never sees |
|---|---|---|---|---|
| `free` (the player) | during play | `act`, `notes`, `note` | as the player | as the player |
| `reflect-self` (core §4.1) | the same session, resumed after `quit` | the same list. `act` gets `run_closed`; `note` requires `at` | its own play context, plus `notes` | as the player |
| `reflect-writer` / `lmgame-reflect` (core §4.3, §4.5) | a fresh session after play | `recap` (read-only), `notes`, `note` | `recap` output; the player's visible transcript only if the player model's policy has `view` (§3.6), which is a separate, recorded writer setting, off by default | hidden reasoning, raw argv, hints, paths |

**Why the tool list doesn't change** (draft 1 restarted the server with a different role). Claude Code's docs don't say MCP config is re-read on `--resume` (review, MCP lens). Dropping a tool mid-conversation also breaks the prompt-cache prefix, while the history still holds `act` calls. A stable list plus the core's phase refusals gives the same guarantee.

**For the core session:** core §4.1 says a `reflect-*` note needs `--at` (L364). Core §4.5 says lmgame-reflect has no `--at` and puts its evidence at `run_end` (L421). The two need reconciling; the likely answer is that `--at` is required only for `reflect-self`.

### 3.3 Planner and executor (System 2 and System 1)

These are **plugins, not tool users**. They exchange JSON over stdin and stdout with autoplay:
- the planner returns `{goal, note?}` (pt:src/autoplay.rs:565-590);
- planner notes are written as `planner` (pt:src/autoplay.rs:582-587);
- the policy, which is the executor, returns buttons.

**Contract here:**
- both see the same observation text a player with the same settings would see;
- NOTES follows the notes setting (pt:src/autoplay.rs:72);
- neither sees paths.

Plan formats (for example a waypoint for plan-completion metrics) belong to the executor-gap spec, not here.

**For the view spec:** view §4.1 says NOTES is "planner input only". Players with memory read on get NOTES today (pt:src/main.rs:935-945). The line should say "every reader with memory read on".

### 3.4 Operator

This is an agent, or the owner's assistant, that drives the harness through the same backend as the human UI (§4.9).
- **Sees:**
  - paths, ledgers, costs, report text and run metadata;
  - `frame` (§3.5);
  - child transcript text only where the producing model's data policy has `view` (§3.6).
- **Never sees:** `playtrace/.env`, keys, hidden reasoning, or transcript text whose policy says no.
- **Spending:** any paid start needs a `cap_usd`, and the assistant gets the owner's yes in chat first. The operator never approves its own spend.

### 3.5 Adapter author

A coding agent following `skills/write-playtrace-adapter/SKILL.md`.
- It uses the CLI (`lint`, `schema`, `new`, `act`, `replay`, `check`) in its own checkout.
- **New:**
  - `lint --json` (§4.10);
  - `frame` (below);
  - the SKILL.md §8 smoke test runs as a player role session (`playtrace play --role player`), not as a hand-assembled brief.
- **Never:** it never pushes, and never reads other games' notebooks.

**`frame`: the debug tool for the operator, the adapter author and the human viewer** (owner, 2026-11-28).
- **What it returns:** a PNG of the game screen at tick T, rendered from replay. It extends today's `frames` plugin and `render.rs` (pt:src/render.rs:45, `<run>/frames/<tick>.png`); the SDLPoP adapter session is building the renderer.
- **Purpose:** checking the text against the picture at the same tick, and the viewer.
- **Never** in a player or writer tool set. The owner's rule is that a blind player never gets it. Since players are text-only by the roadmap, this spec keeps it out of every player and writer set, including told and assisted ones.
- **Schema:**
  ```json
  {"name": "frame",
   "description": "Render the game screen at a tick of a run as a PNG, from replay (slow for late ticks: replay runs up to that tick). Debugging and viewing only.",
   "inputSchema": {"type": "object", "properties": {"run": {"type": "string"}, "tick": {"type": "integer"}}, "required": ["run", "tick"], "additionalProperties": false}}
  ```
- **Output:** MCP `image` content (`image/png`), plus a text line `frame <run> tick T, <w>x<h>`.
- **Errors:**
  - `tick_out_of_range`, which names the run's last tick;
  - `no_renderer`, when the adapter has no frames capability.
- **Backend:** `playtrace frame --json <run> <tick>` writes the PNG and prints its path, per the §4.9 table.

### 3.6 Data policy per model (confirmed: core §1.8, 2f722c0)

**Superseded, 2026-12-29:** the owner removed `view` and `store`. Visible text is always kept and shown. Only `train` is left (`docs/run-settings-and-memory-0.md`). The rest of this section is the plan as it was.

The core spec now owns the policy. It lives in the run config's `[data_policy]` table. For closed models, `view` and `store` default to true for visible text and `train` to false. Where the paragraphs below differ, core §1.8 wins. In particular, the "every flag false" default below is superseded. backend.md §5.3 enforces the policy in the backend.

- **What the policy says:** for each provider and model, `view`, `store` and `train` flags for that model's **visible transcript text**. Hidden reasoning is never included.
- **Where it lives:** in the run config, recorded in the header in the style of core §1.2. Where and how is a core-session decision.
- **Defaults:** every flag is false until the owner confirms the policy, which is today's no-transcript rule.

| flag | gates |
|---|---|
| `view` | a reflect-writer (as a recorded writer setting), the operator or the human UI reading that model's transcript text |
| `store` | keeping it beyond the session: claude.json `result`, stream logs, API messages. With `store` false the connector keeps metadata only |
| `train` | its use in fine-tuning data (W4, `export-imitation`) |

- **No effect on the player:** a player never sees another session's transcript under any policy. Its memory is the notebook.
- **Recorded, not model-visible:** the policy is not model-visible, so it isn't in `surface.json`. The ledger records the effective policy for each session.

---

## 4. The contract

### 4.1 Transports

| | Bash (relay) | MCP (`playtrace mcp`) | API loop (`playtrace play`) |
|---|---|---|---|
| run | wrapper-pinned (pt:scripts/stage_c/relay_wrap.py:24-51); later `PLAYTRACE_RUN` (core §1.4) | `--run` at launch | `--run` at launch |
| role | `PLAYTRACE_ROLE` exported by the wrapper | `--role`, which sets it for the binary | the same |
| model-visible text | stdout and stderr | `content: [{type: text}]` only | `tool_result` text only |
| envelope (machine) | none | `_meta["playtrace/envelope"]` | kept by the loop, never sent to the model |
| errors | `error…` on stderr; exit 2 or 1 | `isError: true` | `is_error: true` |
| client tool names | `playtrace act` (a Bash command) | as the client shows them, e.g. `mcp__playtrace__act` | bare `act` |

**Transport is part of the stimulus:** the tool names, the `{call}` line and the error channel all differ. A study fixes one transport for all arms, and §4.7 enforces it.

### 4.2 Player tools

The wire schemas below use only keywords that strict tool schemas accept, so there are no `min*`/`max*` keywords. Limits are stated in the descriptions and enforced by the server, which returns `usage` or `note_too_long`. The descriptions are exact strings and are hashed. There are no MCP annotations on player tools: they are untrusted hints with no consumer here, and draft 1 got `idempotentHint` wrong for `note`.

**`act`**
```json
{
  "name": "act",
  "description": "Advance the game or look at it. The game is frozen between calls; only step, wait, wait-until and tap advance time, and they do it instantly. `command` is one command or several separated by ';' (up to 2000 characters); all are checked before any runs, and only the last prints what you see. Run `help` once for the commands and the buttons. Returns plain text: the tick, the events, and what you see now. Send one act at a time and wait for its result; a second act sent before the first returns is refused. If a call fails, its text says whether anything ran; read the fix line before sending a corrected command.",
  "inputSchema": {
    "type": "object",
    "properties": {
      "command": {"type": "string", "description": "e.g. `look`, `step 20 right`, `step 10 right; step 5 right jump`, `help`"}
    },
    "required": ["command"],
    "additionalProperties": false
  }
}
```

**Why there is no button enum:**
- a per-game enum would put real button names into the tool definition, which a lexicon run must not show (core §3.3);
- one string keeps one grammar across `help`, Bash and the API.

Buttons come from `help`. An unknown button is refused with the valid, lexicon-mapped list (pt:src/main.rs:798).

**`note`.** The `at` property is present only when memory write is `reflect-self`. That schema is hashed as its own line.
```json
{
  "name": "note",
  "description": "Keep one fact for later runs of this game: what you learned, where, and what to do, in about 500 characters or fewer. Notes are hypotheses; later players see them below the observation, and they never override it. To change a note, pass its id in `replaces`; to withdraw it, also set `retract`.",
  "inputSchema": {
    "type": "object",
    "properties": {
      "text": {"type": "string"},
      "replaces": {"type": "string", "pattern": "^[0-9a-f]{8}$"},
      "retract": {"type": "boolean"},
      "claim": {"type": "object", "additionalProperties": false,
                "properties": {"key": {"enum": ["tap_rise", "full_jump_rise", "full_jump_across"]}, "tiles": {"type": "number"}},
                "required": ["key", "tiles"]},
      "at": {"type": "integer", "description": "The tick the note is about: one shown after an act this session (0 or more). Required now; play is over."}
    },
    "required": ["text"],
    "additionalProperties": false
  }
}
```

The server enforces:
- the existing 2,048-byte JSON line limit (pt:src/notebook.rs:21, 129), as `note_too_long`. It counts bytes, not characters;
- `at` together with `retract` is refused (core §4.2);
- `--by`, `--game` and `--notebook` don't exist for the agent.

**`notes`** (memory read on)
```json
{
  "name": "notes",
  "description": "List the notes you may read for this game, newest first, each with its id and whether the run checked it.",
  "inputSchema": {"type": "object", "properties": {"all": {"type": "boolean"}}, "additionalProperties": false}
}
```

Under a role, the header is `N of M notes`, not `… entries in <path>` (pt:src/notebook.rs:424).

### 4.3 Text, errors and the envelope

**Success text** is today's CLI stdout, unchanged.

**Error text** has three lines. It is the same on MCP and API, and on the CLI's stderr when `PLAYTRACE_ROLE` is set or the run has new settings:

```
error[unknown_button]: unknown button "jmup"; buttons: left right up down jump run
nothing ran; tick 1200
fix: use one of the buttons above, e.g. `step 10 right jump`
```

**Partial batch** (an adapter failure on command 3 of 3):
- the success text of commands 1-2 comes first;
- then `error[adapter_failed]: command 3 of 3 failed; ran 2 of 3; run closed at tick 1260`.

The daemon drops that earlier output today (pt:src/daemon.rs:334-336). Changing this alters daemon reply bytes even for legacy runs, which is allowed because the daemon is Experimental.

**The envelope** is machine-only. Its consumers are the connector (busy and lost-result handling), `surface.json`/ledger metrics, and tests:

```json
{"tool": "act", "ok": false, "ran": 0, "of": 1, "tick_before": 1200, "tick_after": 1200, "closed": false,
 "error": {"code": "unknown_button"}}
```

**One source.** `run_line` today streams text and returns only `Flow` (pt:src/main.rs:~1100). So:
- `Flow::Done`/`Usage` gain a struct carrying `ran`, `of` and `tick_before`;
- the daemon `Response` gains `tick_before`, `ran`, `of` and `code_name` (today it has `code`, `output` and the post-tick, pt:src/daemon.rs:78-82, 314);
- the direct path writes it to a hidden `--envelope <file>` flag.

Connectors never parse text to get these fields.

### 4.4 No retries; concurrency; `expect_tick` later

**MVP rules for connectors:**
1. **One `act` in flight per session.** The MCP server holds a mutex. A call that arrives while another runs returns `error[act_busy]`, `nothing ran; tick T`, with the fix "wait for the previous act's result". This covers parallel tool calls in one assistant turn. The daemon accept loop would otherwise serialize them in an arbitrary order (pt:src/daemon.rs:~243).
2. **Never resend `act`.** If the connector's own transport times out (the daemon has only a 10 s server-side read timeout on the request line, pt:src/daemon.rs:~250-256, and no client timeout), it:
   - reads the tick with the daemon `ping`/`status` (pt:src/daemon.rs:145-155);
   - returns `error[result_lost]` with `tick_before` and `tick_now`;
   - adds the fix `if tick_now equals tick_before nothing ran; otherwise it ran: call act look before deciding`.

   It never replays to find the tick, because replay re-runs the whole run.

**`expect_tick`** (Phase B, built only when a lost result is seen in a real run). It is an optional `act` parameter, spelled `--expect-tick N` on the CLI. The act runs only if the run is at that tick, else `error[stale_tick]` and nothing is recorded. This is HTTP `If-Match`/412 applied to ticks: it is stateless, needs no dedup store, and uses a value the model already reads. Two prerequisites first:
- **A run lock on the replay path.** Today two processes can both `Run::resume` at tick T and both append (pt:src/daemon.rs:114-131 falls through to pt:src/main.rs:~704; there is no flock in run.rs or main.rs). The lock is an exclusive flock on the open `inputs.jsonl`, held from resume to record. The tick check happens after it is taken. Without the lock, `expect_tick` guarantees nothing.
- **A daemon protocol version.** `Response` carries `proto: 1`. A client refuses to send `expect_tick` to a daemon that omits it, because an older running daemon would ignore the field, which is `serde(default)` with no `deny_unknown_fields` (pt:src/daemon.rs:53-82).

The no-lock hazard exists today (G19), independent of this spec.

### 4.5 Error codes

The code is stable. The message is today's text, minus any path when `PLAYTRACE_ROLE` is set.

| code | from | ran? |
|---|---|---|
| `usage` | parse errors (pt:src/main.rs:784-865); the empty command (pt:src/main.rs:710 and daemon `Flow::Empty`, today exit 1); schema violations the server catches | nothing |
| `unknown_command` | pt:src/main.rs:864 | nothing |
| `unknown_button` | pt:src/main.rs:798 | nothing |
| `unknown_kind` | pt:src/main.rs:1085 | nothing |
| `batch` | pt:src/main.rs:1113, 1124 | nothing |
| `act_busy`, `result_lost` | §4.4 (connector) | nothing / unknown |
| `run_closed` | pt:src/run.rs:363-365, without the dir | nothing |
| `adapter_failed` | pt:src/run.rs:500-505; daemon `Dead` (pt:src/daemon.rs:336, 349). Under a role the model gets a fixed message; the error chain, which can hold adapter paths and stderr, goes to `<run>/cycle/adapter-error.txt` | `ran i of n`; run closed |
| `daemon_unavailable` | socket gone, spawn or ready timeout; the connector says so instead of silently falling back to a second writer | nothing |
| `setting_fixed` | core §1.3 (shown to the player as `this session can't change <field>`) | nothing |
| `not_in_role` | a tool or command outside the role (on Bash, the REFUSE text) | nothing |
| `note_later` | `note` during play on a reflect-self run (core §4.1) | nothing written |
| `note_empty`, `note_too_long`, `bad_claim`, `no_such_note`, `at_out_of_range` | pt:src/notebook.rs:~209, 130, ~236-239, 392; core §4.2 | nothing written |

**Exit codes** stay 2 for usage and 1 otherwise. `empty command` moves to `usage`/2 only under a role or on new-settings runs.

**Client-side rejections.** A client that rejects input against the schema before calling the server produces its own message. Nothing in this spec reaches the model in that case, which is why the schema is kept minimal and the server validates the rest.

### 4.6 Observation format and size

**Order, as today** (pt:src/main.rs:956-1060):
1. `tick N`;
2. `event …` lines, with flight events hidden (pt:src/main.rs:965);
3. perception, either adapter text or `view-text/0` (view §4.1) once a view exists;
4. EXPERIENCE (pt:src/experience.rs:384-400);
5. NOTES (pt:src/notebook.rs:324-341);
6. the stop line;
7. `tip:`;
8. a blank line.

`look` prints only items 3-5. A batch prints `> cmd` plus tick and events for each command, and the perception after the last one only.

**The view** doesn't exist in code (subagent grep). Only the profile name `platformer/0` does (pt:src/facts.rs:12). The view's tag is `platformer/0`, in a file named `-1`. The player contract doesn't depend on it.

**Sizes today:**
- **Mari0:** `mari0/runs/20261127T215526Z-s7-R-notes-k05/cycle/final-look.txt` is 1,565 chars, about 390 tokens. EXPERIENCE is 733 chars of that, 47%. The Legend and "1 character per tile" repeat on every act.
- **SDLPoP:** `sdlpop/runs/20261125T053016Z-s0` autoplay input is 663 chars, about 165 tokens, with no EXPERIENCE (the adapter declares no flights). This sample is autoplay input, not an `act` response *(inferred)*.
- **NOTES:** at most 5 shown notes (pt:src/notebook.rs:23), each up to a 2,048-byte entry (pt:src/notebook.rs:21).
- **Growth:** median input per request grew from 18k to 45k tokens in the R-notes arm (pt:reports/relay-pilot-2026-11-28.md:38 (not published)). The split between NOTES and plain history wasn't measured *(inferred)*.

**Caps are deferred and become a recorded setting, not MVP.** A cap on shown notes cuts the memory treatment, and writers differ in note length, so a cap could bias the comparison between writers. The rules:
- **When:** before any cap, measure note and response sizes (pieces, view §4.2) in the MCP smoke and in the existing notebooks.
- **Value:** set caps from the p95, so little is cut.
- **Where:** prefer enforcing at write time (`note_too_long`, which the writer sees) over cutting at display time.
- **Recording:** record `note_cap` and `response_cap` in the header (core §1.2 style), pre-register them, keep them identical across arms, and report the cut rate per arm.
- **Order:** the cut order is view §4.2's.

**Static repetition** (the Legend, the KEY lines, unchanged EXPERIENCE) stays. Observations are stateless: replay regenerates them, and context resets need them. A "first act only" variant would be its own pre-registered arm, decided before a study and never inside one.

### 4.7 Help, prompts and the surface record

**Help under a role** (when `PLAYTRACE_ROLE` is set):
- no `<run-dir>`, `<game-dir>` or run argument;
- NOTES_HELP reads ``to keep a fact for later runs: `note "<what you learned>"` …`` on Bash, and "use the `note` tool" on MCP and API;
- told and hint preamble lines are filtered as in the observation (§3.1).

Without a role, help is today's text.

**One renderer.** Templates are compiled into the binary (`include_str!`), so they follow the pinned binary sha (pt:src/pin.rs). `playtrace prompt --role R --transport T --acts N [--continuing] --preset P` prints the filled system and user prompts. relay.sh calls it, so slot logic isn't duplicated in bash. Templates:

| id | role | notes |
|---|---|---|
| `relay-0` | player | **today's relay prompt, byte for byte** (pt:scripts/stage_c/relay.sh:110-118). Used by the first memory study and anything compared with the notes-probe or relay-pilot data |
| `player-1` | player | the template below (the Bash wording: `playtrace act`); later studies only; a study never mixes it with `relay-0`. The MCP and API transports use `player-2` (the `step`/`look`/`help` wording), not `player-1` |
| `reflect-a` | reflect-self | core §4.1 REFLECT_A, verbatim |
| `writer-lmgame` | lmgame-reflect | core §4.5 |
| `operator-0` | operator | later |

**`player-1`** (the system prompt). The user message is `Play about {acts} act commands; the session ends after the last one.`, or `Play about {acts} act commands.` when reflect is on (core §4.1).

```
You are playing a video game. The game is frozen between your commands: each act advances it, instantly, and shows what you see now. {call}
Start with `act look`, then run `act help` once to learn the commands and the buttons.
Try to make progress: finish the objective, clear challenges, survive. Read each result before choosing the next command.
{continuing}{notebook}When done, reply with one sentence on how far you got.
```

**Slots:**
- **`{call}`:**
  - Bash: ``Write every command as `playtrace act <command>`, one per call, with nothing before `playtrace`; the session's run is filled in for you.`` This puts the pilot's proposed fix (pt:reports/relay-pilot-2026-11-28.md:105 (not published)) into the template.
  - MCP and API: `Use the act tool for every command.`
- **`{continuing}`:** relay chains with k ≥ 2.
- **`{notebook}`:**
  - It is keyed on the preset's **memory-read setting, not on notebook content**. The `read`-preset none arm with an empty notebook gets it too.
  - The text is `A notebook for this game persists across runs; read it with notes.`, and with write `free` it adds `, or add to it with note`.

**How `player-1` differs from `relay-0`:**

| `relay-0` | `player-1` |
|---|---|
| one `-p` string; system prompt from player.md | system prompt from the template; a one-line user message |
| no goal or survival line | "Try to make progress: …" (as player.md has today) |
| `Start with: playtrace act look` | `act look`, then `act help` once |
| "read it or add to it if you want" for every notebook arm | add only with write `free` (the reader arms have no `note`) |

**`surface.json`** is written per session to `<run>/cycle/surface.json`; it is additive, and `cycle/prompt.txt` stays. Each field gets a sha256 and is stored:
- `template_id`, plus the hashes of `system` and `user`;
- `tools`: the definitions as served, sorted by name, plus `tool_names_seen`, the names as the client reports them (Claude Code's init metadata, or the API request);
- `help`, and MCP `instructions`;
- `transport` and `role`;
- `client`: claude CLI version or API SDK version, the model id, the full flag set, the profile directory hash;
- `isolation`: pass or fail (§6 item 8).

**Comparisons are per field, not one aggregate.** Arms legitimately differ in `tools` (for example `notes` present or absent).
- A study pre-registers the fields that must be equal across all its sessions: `template_id`, `system`, `help`, `transport`, `client`, and `tools` within a reader group.
- `study start` refuses a session that differs.
- This replaces core §4.1's `prompt_sha256` assertion with a superset.

The observation text is the game itself and stays outside the hash on purpose.

### 4.8 Pinned and chosen

| pinned at launch, recorded | chosen by the agent | never settable by the agent |
|---|---|---|
| run, game, adapter, build | commands, buttons, frames, batching | run, game, notebook |
| role, transport, `PLAYTRACE_ROLE`, template | when to `look` or `help` | `--facts`, `--strict`, `--notes`, `--experience-since-fork` |
| preset expansion (core §1.2, §1.5) | whether to note (when the tool is listed), the text, a claim, `replaces`/`retract` | `--by` (always `agent`) |
| models, client, flags, profile | when to stop, within the budget | `at` outside reflect-self |
| act budget, max turns, cost cap, caps when they exist | | anything on another run |

### 4.9 Operator and the human UI: one backend (after the MVP)

**Rule:** every capability the human UI shows is a `--json` command that the operator MCP role also exposes, and the other way round. The source of truth is split by owner:

| owner | commands | today |
|---|---|---|
| core binary (run-level) | `games --json` (from the `PLAYTRACE_ROOTS`/config list, `--root` as override), `presets --json`, `new --json --preset`, `status --json <run>`, `replay --json`, `check --json`, `lint --json` | none have `--json`; only `notes --json` and `act look json` exist; no `games` or `status` (subagent grep) |
| study script (experiment-level; owns the ledger and cost logic) | `study.py plan|start|status|stop --json` (`start` needs `--cap-usd`) | relay.sh, cycle_status.py and relay_lib.py, which print plain values |
| either | `reports --json`, `reports read --offset --limit` | none |
| core binary (debug) | `frame --json <run> <tick>`, which writes a PNG and prints its path; MCP returns it as image content (§3.5) | `render.rs` and the `frames` plugin, with no agent-facing command |
| core binary (policy) | transcript reads gated by the data policy (§3.6) | none |

**Why the split:**
- the ledger format and the cost rules are Python-owned (pt:scripts/stage_c/relay_lib.py, relay.sh:~160-175);
- a Rust reader would be a second parser of the same format;
- a core binary that execs repo scripts would be tied to a checkout.

**JSON outputs:**
- they are objects with a schema tag (`{"schema": "playtrace.games/0", "games": [...]}`), so they can grow;
- PROTOCOL.md gets a row saying agent `--json` outputs are Experimental;
- no new flag takes an optional value. pt:src/main.rs:80, 168 and 323 show the `num_args = 0..=1` trap.

**Cost** comes from claude.json and OTel metadata, never from result text.

**Inspect `view`** could replace a read-only report viewer if logs were ever exported in Inspect's format. Launching runs and controlling spend stay ours.

**Hand-over** to the human-UI session is in the shared notes folder.

### 4.10 Adapter author

| need | today | contract |
|---|---|---|
| machine-readable lint | `✓`/`✗` text, exit 1 on failure (pt:src/lint.rs:46-66); a `Check` holds `name`, `hint` and `problems: Vec<String>` (pt:src/lint.rs:15-25) | `lint --json` gives `{schema: "playtrace.lint/0", checks: [{name, ok, hint, problems: [string]}], warnings: [string], failed_count}`, with only JSON on stdout and exit codes unchanged |
| smoke test | a hand-made brief with placeholders and `act <dir>` (SKILL.md §8, ~278-297), unhashed | `playtrace play --role player --run <fresh run>` with `player-2` (the tool wording; `player-1` is the Bash wording); `surface.json` recorded |
| steps that need a human | separability go/no-go, `check` false positives, GOAL, PLAYTRACE_NOTES.md | marked "owner" in the skill; the agent stops and asks |

---

## 5. Audit: today's agent surface against the contract

**Evidence labels:**
- **measured:** a report counted it;
- **code:** read in code; the review spot-checked 14 citations and all matched;
- **mechanism:** a failing code path not observed in runs;
- **docs:** a documentation conflict.

| # | gap | where | evidence | fix (§) | phase |
|---|---|---|---|---|---|
| G1 | **Shell variables:** `P=<path>; R=<path>; $P act $R …` was refused by the allow rule and the player stopped. 20% of sessions were empty (4 of 20; 1 in attempt 1) | pt:reports/relay-pilot-2026-11-28.md:94 (not published), :18 | measured | no shell on MCP/API; the `{call}` line on Bash (§4.7) | MVP |
| G2 | **`<run-dir>` in help and prompts,** while the relay prompt says "no run directory" | NOTES_HELP pt:src/main.rs:948; pt:players/claude/.claude/agents/player.md and player-sonnet.md:8-10; pt:scripts/stage_c/cycle2.sh:28-31; vs pt:scripts/stage_c/relay.sh:110 | docs; no failure rate | role help (§4.7) | MVP |
| G3 | **Flags glued into note text:** an unknown flag's value stays in the text (`--at 4200` → "… 4200"); any word starting with `-` is dropped | pt:scripts/stage_c/relay_wrap.py:42-43 | mechanism | typed `note` (§4.2); the wrapper fix in core §1.4 | MVP |
| G4 | **Paths shown to the player:** the `notes` header, the `--replaces` error, open and lock errors, the closed-run error, and adapter error chains | pt:src/notebook.rs:424, 392, ~135-136; pt:src/run.rs:363-365; pt:src/daemon.rs:336, 349 | code | redaction under `PLAYTRACE_ROLE` (§4.5); a test with a marker path | MVP |
| G5 | **No tick on error:** stderr has only `error: …`; the daemon has `tick` but `try_act` prints only `output` | pt:src/main.rs:711-715; pt:src/daemon.rs:78-82, 126-131 | code | error text (§4.3) | MVP |
| G6 | **A mid-batch adapter failure drops the earlier output** | pt:src/daemon.rs:334-336 | code | §4.3 | MVP |
| G7 | **No guard against concurrent or resent acts** | pt:src/daemon.rs:53-75, ~243 | mechanism *(inferred)* | `act_busy`, no resends (§4.4) | MVP |
| G8 | **Only the user prompt is hashed:** not the agent-file system prompt, help, client, flags or tool names. cycle2.sh's prompt is unhashed (it holds paths); cycle.sh saves none | pt:scripts/stage_c/relay.sh:119-120; cycle2.sh:28-40; cycle.sh:20-26 | code | `surface.json` (§4.7) | MVP |
| G9 | **A shown note has no length cap** (up to 2,048 B × 5) while input grew from 18k to 45k tokens | pt:src/notebook.rs:21, 23; pt:reports/relay-pilot-2026-11-28.md:38 (not published) | code; growth measured, cause *(inferred)* | measure, then a recorded cap (§4.6) | later |
| G10 | **Static lines repeat on every act** (EXPERIENCE is 47% of a Mari0 look) | the Mari0 sample (§4.6) | measured, n=1 | kept stateless (§4.6) | none |
| G11 | **player.md's command list** leaves out `tap`, `quit`, `;` and `note`/`notes` | pt:players/claude/.claude/agents/player.md | code | `player-1` defers to `help` | later studies |
| G12 | **The owner's config leaked into players** (hooks, the Gmail MCP with 248 hits, the advisor: $1.142 vs $0.148). Fixed only on the claude-CLI profile path | pt:reports/audit-2026-11-28.md:56-65 (not published); pt:reports/notes-retest-2026-11-27.md:43 (not published), 109, 117; pt:players/claude/run-child.sh:8-9 | measured | isolation per transport, a hard check (§6 item 8) | MVP |
| G13 | **Short sessions with no refusal** (0, 4 and 5 acts) | pt:reports/notes-probe-2026-11-28.md:25-27 (not published) | measured | not a contract bug; the budget line is a deferred setting | none |
| G14 | **No operator backend:** no `games`/`status`; `--json` only on `notes`/`look`; cost in Python only | pt:scripts/stage_c/cycle_status.py, relay_lib.py | code; subagent grep | §4.9 | after the MVP |
| G15 | **`lint` is text only;** the smoke brief is hand-made and unhashed | pt:src/lint.rs:46-66; SKILL.md §8 | code | §4.10 | after the MVP |
| G16 | **`empty command` exits 1** while usage errors exit 2 | pt:src/main.rs:710; the daemon's `Flow::Empty` | code | `usage` under a role (§4.5) | MVP |
| G17 | **The view spec's tag and its NOTES line conflict with the code** | view §4.1; pt:src/main.rs:935-945 | docs | a view spec edit (§3.3) | with W1 |
| G18 | **`--notes both` is read as `--notes` plus a stray word** | pt:src/main.rs:80 | code | core §1.7 | core |
| G19 | **No run lock on the replay path:** two `act` processes can both resume and append | pt:src/daemon.rs:114-131; pt:src/main.rs:~704 | mechanism | flock (§4.4) | before `expect_tick` |
| G20 | **`help` prints the preamble's hint lines**; filtering is unverified for blind runs | pt:src/main.rs:1052-1057 | code; the filter not checked | filter under a role (§3.1) | MVP check |

**Kept, because they already meet the contract:**
- parse-all-then-run with "nothing ran" (pt:src/main.rs:1104-1113);
- button and kind errors list the valid values (pt:src/main.rs:798, 1085);
- the idle tip (pt:src/main.rs:~978-985);
- the wrapper's refusal message (pt:scripts/stage_c/relay_wrap.py:16);
- the path-free, hashed relay prompt (pt:scripts/stage_c/relay.sh:110-120).

---

## 6. MVP and order

**MVP: what must land with the MCP connector.** The connector would otherwise carry today's gaps into a new transport.

1. **Role-pinned server.**
   - `playtrace mcp --run R --role player` serves the role's fixed tool list (§3, §4.2). The reflect-self turn uses the same role, and the reflect-writer role comes later. `playtrace play` uses the same definitions.
   - It pins with today's per-call flags, as relay_wrap.py does, and switches to header settings when core §1 lands.
   - The resumed reflect turn needs a server that opens a closed run without `Run::resume`, which bails (pt:src/run.rs:364).
2. **Text and errors** (§4.3, §4.5): unchanged success text; three-line errors; partial-batch output.
3. **The envelope on a side channel,** from one source: `Flow`, the daemon `Response`, `--envelope` (§4.3).
4. **One act in flight, no resends:** `act_busy`, `result_lost`, `daemon_unavailable` (§4.4).
5. **`PLAYTRACE_ROLE` redaction:** no paths, fixed adapter-failure text, role help, the hint filter in help (G4, G20, §4.7).
6. **`playtrace prompt`** with `relay-0` and `player-1`; relay.sh calls it.
7. **`surface.json`** with per-field hashes, and the study-level equality check (§4.7).
8. **Isolation, checked per transport, failing the session when it fails:**
   - **claude CLI (Bash or MCP):** the profile (pt:players/claude/run-child.sh, settings.json), `--strict-mcp-config` with only `playtrace mcp`, and the advisor disabled. The check is that `tool_names_seen`, from the init metadata and not transcript text, equals the role's list.
   - **API loop:** there is no user config by construction. The check is that the request's tool list equals the role's.
9. **Tests, with no model calls:**
   - MCP text equals CLI stdout for the success and error fixtures;
   - each error code fires once;
   - `act_busy` under two concurrent calls;
   - no output under a role contains a marker string planted in the run, notebook, study and adapter paths;
   - `surface.json` fields are stable across two launches with the same settings;
   - the none arm and a read arm have equal `system`/`help`/`template_id`.

**Later:**
- **Reflect-writer and lmgame-reflect tools** (`recap`), when core §4.3/§4.5 are built.
- **Measured caps** as recorded settings (§4.6).
- **The operator backend** (§4.9): run-level `--json` first, then the study script, then the human UI on the same table.
- **`lint --json`,** and the smoke test through `playtrace play` (§4.10).
- **`expect_tick`,** after the run lock and the daemon `proto` field (§4.4), and only if a lost result is ever seen.

**Proposed order:**
1. The owner's answers to §7.
2. The connectors session builds MVP items 1-9 against this spec.
3. One Haiku MCP smoke session (about $0.04; approved, run by the connectors session). It checks only that the surface works end to end: `surface.json` is written, the text equals the CLI, there are no paths, and isolation passes. It does **not** show that G1 is fixed.
4. The G1 check (approved): 10 MCP sessions, pre-registered, passing with 0 empty or refused sessions. That gives a one-sided 95% upper bound of about 26% on the empty rate, against today's 20%, so it rules out only a much worse rate. About $0.40.
5. Core §1 Phase A lands; the server switches to header settings.
6. Reflect-self over MCP.
7. Measured caps (if needed), the operator backend and UI, `lint --json`.

---

## 7. Owner decisions (2026-11-28)

1. **Spend:** the smoke session (about $0.04) and the 10-session G1 check (about $0.40) are **approved**, to run once the connector MVP is built. The connectors session runs them.
2. **Operator backend:** built **after the memory write-up**. §4.9 is the agreed table.
3. **`frame` tool:** added for the debug and operator roles and the viewer, never for a player (§3.5).
4. **Transcript access:** becomes a per-model data policy (§3.6), **pending the owner's confirmation**. Until it is confirmed, every flag is off.

**Still open:** confirmation of the data policy, and where it lives in the run config (core session).

**Decided here, with the reasons in the sections:**
- no per-game button enum, and `command` as a string (§4.2);
- no `structuredContent` or annotations on player tools (§4.2, §4.3);
- one act in flight with no resends now, and `expect_tick` later behind a lock (§4.4);
- caps deferred, as a measured and recorded setting (§4.6);
- stateless observations, with the budget line only as a pre-registered setting (§4.6, §1);
- `relay-0` kept for the first study (§4.7);
- a stable tool list for reflect-self (§3.2);
- the backend split between the core binary and the study script (§4.9);
- no reasoning fields (§2).

---

## 8. Not in this spec, and notes for other sessions

**Not in this spec:**
- context resets and summarization inside a session: a connector setting, recorded in `surface.json` `client`;
- a critic or observer model;
- images or pixels;
- the Gym wrapper (core §7).

**For the core session:**
- reconcile `--at` for reflect writers (core L364 vs L421; see §3.2);
- `PLAYTRACE_ROLE` is a new environment variable this spec relies on, to be recorded in core §1.4's table.

**For the view spec:** the tag and file-name mismatch, and the NOTES "planner input only" line (§3.3).

---

## 9. Review log

**Draft 1** (15b0110) was reviewed by five lenses: agent tool/MCP, protocol + CLI, LLM-eval validity, why-auditor and prior-art.

**Applied:**
- Strict-schema keywords were removed.
- The envelope moved from `structuredContent` to `_meta`, because Claude Code's handling is unverified and the model would read the envelope.
- Reflect keeps a stable tool list instead of a server restart.
- `expect_tick` is deferred behind a replay-path lock (G19) and a daemon `proto` field; `act_busy` was added for parallel calls.
- `relay-0` is kept for the first study; the `{notebook}` slot is keyed on the read setting.
- The surface hash gained the client, flags, seen names and `instructions`, and is compared per field and fixed per study.
- Caps are deferred as a measured, pre-registered setting.
- Isolation is defined per transport as a hard check.
- Path redaction is triggered by `PLAYTRACE_ROLE`, and adapter error chains are hidden.
- The operator split: run-level `--json` in core, studies in the script, objects with a schema tag, no optional-value flags.
- `lint --json` matches the real `Check` struct.
- One template renderer, `playtrace prompt`.
- n=1 smoke is not taken as evidence for G1.
- The spend-estimate protocol was dropped; a cap plus the owner's yes remains.
- The planner waypoint moved to the executor-gap spec.
- TextArena, TALES, Inspect and RFC 9457 were added to §1 as checked.
- The daemon timeout line was corrected.

**Not applied:**
- "Cut §4.9 entirely" (why-auditor): the task asks for the operator contract and a shared backend, so it is kept as a table and moved after the MVP.
- "Drop the §1 table" (why-auditor): kept, but trimmed to the rows that drove a decision.
