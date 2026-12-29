# playtrace UI for humans (spec, draft 2.7, 2026-11-28)

**Status (2026-12-29): Phase 1 is built** (`playtrace view`, with the labeling page). Phases 2 to 4 (`playtrace serve`, playtest reports, regressions) are not. The text below is the design of 2026-11-28.

Additive: v1 behaviour, recorded runs and replay stay as they are.

**Scope:** what a person uses to see what happened in a run and in a study. Later, also to start runs and read playtest reports.

**Related specs:**
- **Agent side:** what a model player sees and types (`act`, MCP, tool loop) is the sibling spec `docs/playtrace-ui/agent-ux.md`, from session `playtrace-agent-ux-spec`. It is in that session's worktree (branch `claude/playtrace-agent-ux-spec-*`), not merged here.
- **Run settings, `--preset`, reflection and the lexicon:** these are core spec 0, `playtrace/docs/run-settings-and-memory-0.md`. This spec reads their fields and doesn't redefine them.

**Direction it serves:** the roadmap, section "Direction" (the roadmap should move into this repo). Research comes first (the SDLPoP memory study), then the write-up, then the executor gap, then the owner's own game as the playtest product. So Phase 1 is for reading runs and studies, and the playtest report waits for roadmap step 4.

**Review:** draft 1 (6e3e9a5) was reviewed through five lenses: playtest product, local web security, replay and data, why-auditor, prior art. §9 lists what changed.

**Conventions:**
- `playtrace/…` is the core repo, and `<game>/…` is a game repo (`sdlpop`, `mari0`, `nxengine-evo`, `hawkthorne`, `mygame`).
- Line numbers are at core `f6fb288`.
- "Measured" means a review subagent ran it on 2026-11-28 on the real run dirs. It read keys and counts only, never transcript text.

## Summary

- **The need:** the owner reads every result through an assistant today. Phase 1 must let him:
  - open a study and see cells, n valid, INVALID reasons and cost, with the script's own numbers;
  - open a run and see, act by act, what the agent typed, what it saw, the notes it was shown, and where it died.
- **Phase 1 is `playtrace view`, not a server.**
  - One new read-only subcommand writes self-contained HTML pages, which `open` then shows. This is the `cargo doc --open` pattern.
  - It replays each run once, in a single pass over all act ticks: measured at 0.3 s for a 558-tick mari0 run, 2.8 s for a 3,862-tick SDLPoP run, and 7.3 s for the largest mari0 run (24,407 ticks). It embeds the reconstructed observations.
  - No HTTP, no port, no token, no new crate, no cloud.
- **Owner decision (2026-11-28):** Phase 1 is this static viewer, so the look and feel get settled first.
- **Starting runs from the UI comes later,** through a small local server. Whether it is Rust plus htmx or a reactive frontend is decided then. Its security design is specified now (§4.3), so it isn't improvised later. A "start run" form writes a run config file; it never passes raw flags.
- **Settings come from declarative config files:** a run config and a study manifest, hashed into the run header (core spec 0, draft 3). Every run page shows the effective config and its hash.
- **Note-kind labels have a place:** the run and study views leave room for the planned LLM-judge note-kind labels (general mechanics, level route, caution, prior knowledge), marked advisory.
- **Reuse:** the files that already exist (`trace/wall/agent/inputs.jsonl`, `checks.json`, `cycle/replay.log`, ledgers, `probe-rows.json`, `probe-analysis.txt`, notebooks), `Run::replay` with its tick list, and `export-perfetto` for a many-run timeline. Rerun and Inspect AI's viewer are possible later exports. Phoenix, Langfuse, Foxglove and DuckDB's UI are skipped (§A.4).
- **What only playtrace has:** tick-exact fork and replay behind every finding, and a hard split between recorded facts, heuristic checks and LLM judgments. In public docs, none of the agent-playtest products (nunu.ai, modl.ai, Regression Games, TITAN, GBQA) shows deterministic repro per finding. That claim rests partly on marketing pages (§A.3).
- **Biggest data gaps:**
  1. Observations aren't stored. For `session` and `autoplay` runs, which are 99% of SDLPoP wall lines, they can't be reconstructed per act.
  2. Nothing proves a reconstruction matches what the agent saw. That needs `obs_sha256`.
  3. The notes tag can't be recomputed as it stood at the time of the act.
  4. SDLPoP, the research testbed, has neither frames nor `layout`.
  5. Studies have no manifest, and two ledger schemas exist.
  6. Deaths carry no position, and no game exports a level map.
  7. Reachability doesn't exist.
- **Phase 1 effort:** a guess of about 4 days (§7).

---

## 1. Users and jobs

| persona | who | top jobs |
|---|---|---|
| **O: the owner** (the named user) | runs the research, reads everything through an assistant today | **O1** read a study: cells, n valid, INVALID reasons, the primary metric as the script computed it, cost vs cap. **O2** open any run in a cell and see what happened (commands, observation, notes shown, deaths). **O3** check a cell's notebooks: what was added in a session, evidence, retracted entries. **O4** later, compare forks of one checkpoint. **O5** later, start runs from presets. |
| **R: another researcher** (future) | reproduces or extends a published study | the same as O1-O3, from the public write-up's run ids |
| **D: a game developer** (future, unvalidated) | playtests their own game; the owner on their own private game is the first | **D1** a playtest report they read in the repo: where agents die, stall, never reach, as recorded facts. **D2** click a finding and watch it. **D3** after a change: what is fixed, what still occurs. **D4** adapter health. |

Phase 1 serves O1-O3 only. D's jobs are Phase 3+, and their done-when is a real private-game bug fixed from the report (§7).

---

## 2. Phase 1: `playtrace view`

### 2.1 Command

```
playtrace view <RUN_DIR | STUDY_DIR | GAME_DIR> [--game DIR] [--out DIR] [--no-open]
```

- **Detection:** a dir with `trace.jsonl` is a run. A dir with `ledger*.jsonl` (top level or `run/`) is a study. A dir with `playtrace.toml` is a game.
- **Output: one root per invocation, outside every repo.**
  - `--out` defaults to `$XDG_CACHE_HOME/playtrace/view/<target name>/` (else `~/.cache/…`, the cache the pins already use). Nothing is written into run dirs, `reports/` or any git tree, so nothing needs ignoring.
  - The root holds `index.html` with its data embedded. A study or game root also holds its run pages under `runs/<game>/<run>/index.html`, and existing frames are copied in. All links therefore stay relative inside one root, and a root can be zipped or moved whole.
  - The command prints the path and runs `open` (unless `--no-open`).
- **Settings:** it takes no run-setting flags.

**Side effects, stated plainly:**
- `Game::for_run` calls `pin::resolve` (`config.rs:275`). That may fill the snapshot cache under `~/.cache/playtrace` and run the game's `prepare` step (a build for nxengine). This is the same as `playtrace replay` today.
- It never writes `trace.jsonl`. Note that `check` does rewrite it (`check.rs:259-281`), so `view` never calls `check`.
- A run whose files are still being appended (a live daemon socket, or an mtime in the last 10 s) is shown without observations and labelled "live".

### 2.2 Game page (`view GAME_DIR`)

A table of runs in `<game>/<runs_dir>` (`config.rs:23, 315`). It is built from headers and line counts only, with no replay. Counts on 2026-11-28 (`ls -d <game>/runs/*/ | wc -l`): sdlpop 54, mari0 515, nxengine-evo 77, hawkthorne 4.

| column | rule (from the replay-and-data review) |
|---|---|
| run, created, seed, start | dir name and header |
| mode / strict / facts; `preset`, `memory`, `who` when present | header (spec 0 §1.2 adds the last three) |
| parent run@tick | `header.parent` (a bare run name) |
| model(s) | distinct `model` in `agent.jsonl` `model_request` (157 of 515 mari0 runs have `agent.jsonl`) |
| **steps** | `wall.jsonl` lines. The column is named "steps", not "acts", because one command can write many lines (§2.3) |
| end tick | sum of `inputs.jsonl` `frames`. `run_end` is present in only 20 of 54 SDLPoP and 376 of 515 mari0 runs, so it is shown only when present |
| deaths | events of the game's death kind with `tick > header.parent.tick`. A fork's trace carries its parent's events: 33 of 223 mari0 forks have pre-fork `fail` events. Kinds: `fail` for mari0, `death` for sdlpop, nxengine and hawkthorne. For the private game, `death` and `setback` both map to `fail` and are shown as two counts. No run has both `fail` and `death` (measured), so nothing is double counted |
| cost $ | sum of `agent.jsonl` `cost_usd`, else `cycle/claude.json` `total_cost_usd`. The two agree in 157 of 157 mari0 runs (measured) |
| replay | ✓ if the last line of `cycle/replay.log` starts `ok: replayed`; else "not checked". The file exists for 13 of 54 SDLPoP runs |
| checks | failure count from `checks.json` (present in 5 runs) |

The table can be filtered and sorted in the page, with plain JS over embedded JSON. Each row links to the run's page when `view GAME_DIR --runs <filter>` generated it into the same root. Otherwise it shows the command `playtrace view <run>` to copy.

### 2.3 Run page (`view RUN_DIR`)

**Layout,** borrowed from Unreal's Visual Logger and PlaytestCloud:
- **Top: a timeline strip** in game ticks. Marks show:
  - deaths (red);
  - `scene` and `room_enter` changes, labelled with `place`;
  - `takeoff`/`land`;
  - `check_failed` (amber);
  - the fork point (`parent.tick`).
  Clicking a mark selects the command group that contains it.
- **Left: command groups.** One row per command the agent issued (rule below). Each row has the tick range, the wall time, the command text, and that command's model requests (tokens, cost, latency).
  - Model requests are joined through `agent.jsonl` `tool_call.acts[]`, not by time windows.
- **Right, top: a frame.** Shown only when `frames/<tick>.png` already exists for a tick in the group (nxengine has `frames/` in 1 run). The page links it relatively and never renders on its own. Phase 1 shows no `layout` schematic, because SDLPoP, the testbed, has no `layout`.
- **Right, bottom, tabs:**
  - *Observation:* reconstructed (§2.4).
  - *Notes shown* (§2.5).
  - *Events:* the raw trace lines in the group.
  - *Checks:* findings whose range covers the group.
  - *Model turns:* the group's visible assistant text and tool calls, gated by the data policy (§2.3a).

### 2.3a Data policy: model turns in the run view

**Superseded, 2026-12-29:** the owner removed `view` and `store`. The viewer shows all visible text, and, folded, the reasoning a provider returned. Only `train` is left (`docs/run-settings-and-memory-0.md`). The rest of this section is the plan as it was.

**The rule.** The run config carries a per-model data policy (core spec 0; confirmed by the owner 2026-11-28). It grants each provider and model three permissions:
- `view`: visible assistant text and tool calls may be shown in the viewer;
- `store`: they may be kept;
- `train`: they may be used as training data.

The viewer reads only `view`.

**What the *Model turns* tab shows:**
- **`view` granted** for the model in that request (from `agent.jsonl` `model_request.model`): the visible assistant text and the tool calls of the group's requests, in order, each tagged with its model.
- **`view` not granted, or no policy recorded:** a placeholder for each request, e.g. "hidden: data policy for `<provider>/<model>` doesn't allow view" or "hidden: run has no data policy (recorded before policies existed)". The request's tokens, cost and latency stay visible.
- **Hidden reasoning:** never shown. Nothing tries to extract it from a provider that doesn't return it as normal output. A request whose reasoning isn't returned says "reasoning not returned by provider".

**Where the text comes from:** the source of the text is the core spec's decision (a stored turn log under `store`). The viewer reads that file. It doesn't parse `cycle/prompt.txt` or OTel bodies itself.

**Generation:**
- `view` re-reads the policy from the run header each time it generates a page.
- A page generated before a policy change keeps the text it embedded, and its footer shows the policy hash it was built under. Regenerating applies the current recorded policy.
- **Header:**
  - **effective config:**
    - the run config file's contents as recorded in the header, with its hash and the study manifest hash when present (core spec 0, draft 3);
    - each field marked as coming from the file, a preset or a default;
    - for older runs without a config, the header fields (mode, strict, facts) plus the per-call flags parsed from the recorded argv, labelled "legacy: no config file";
  - build and core sha;
  - the replay badge: "replay-deterministic ✓ (N hashes match)" when `replay.log` says ok, else "not checked". This badge proves only that the recording replays. It is not evidence that a finding recurs (§3.4);
  - copy buttons for `playtrace fork <run> --at T` and `playtrace bundle <run> A-B --frames-every N`, with the run named relative to its game dir.

**Command groups.** `WallStamp` is written once per `step_until` call, with the tick *before* the step (`run.rs:386-420`, `protocol.rs:662-678`). One command can therefore write many lines:
- a `tap --until` loop;
- a `;` batch: mari0 has lines like `step N right run;step N right run;…`;
- a whole `session`;
- an `autoplay`.

Its output (tick, events, observation, NOTES block) prints once, after the last line. `look`, `hash` and `layout` leave no wall line.

For runs whose lines come from `act`, a group is found as follows:
1. **When `agent.jsonl` exists:** one group per `tool_call`, whose `acts[]` lists the start ticks of the wall lines that call produced. In `mari0/runs/probe-ckA-p42` this gives `[0]`, `[30]`, …
2. **Otherwise:** one group per wall line, except that lines whose command is a `;` batch or a `--until` are merged with the following lines of the same `(command, agent_session)` while the wall time is contiguous (next `wall_start` − `wall_end` under 50 ms).

Identical commands issued back to back are separate groups, and agents do this constantly: probe-ckA-p42 has 48 wall lines but only 14 distinct commands.

The group's observation tick is `last.tick + last.frames`.

The relay records the client's full `act` argv, flags included, even through the daemon: all 48 lines of probe-ckA-p42 carry `--notes=both --notebook … --experience-since-fork`. This was checked directly.

For `session` and `autoplay` lines there is no per-command boundary, and the stdin line isn't recorded. Measured in SDLPoP: 3,836 wall lines, of which `autoplay` 3,120, `session` 685, `act` 31. Those runs show steps without observations and the label "observation not reconstructible for session/autoplay runs".

### 2.4 Observation reconstruction

- **Method:**
  - One `Run::replay_with` pass per run, given the list of every group's observation tick. The `observe: &[u64]` path already collects many ticks in one pass, as `project` uses it (`project.rs:817-826`).
  - Then render the `look` text with the view that `act` would have used: `View::of_run(header, strict, facts)` (`facts.rs:105`), with `strict` and `facts` parsed from the recorded argv in `command`.
  - `act` stores its full argv (`Invocation::from_env`, `run.rs:55-60`). Mari0 has 687 wall lines with `--notes`/`--notebook` and 1,295 with `--experience-since-fork` (measured), so per-call flags are recoverable for `act` runs.
- **What replays exactly:**
  - the game observation;
  - the EXPERIENCE lines, which are a pure function of run files up to the tick (`experience.rs:3-7`).
- **What doesn't replay exactly:** the NOTES block (§2.5).
- **Failure:** a hash mismatch aborts the whole replay (`run.rs:301-327`). The page then shows "replay failed at tick T: no observations" and the error. It never shows partial or guessed text.
- **Label:** every observation is marked "reconstructed". Once the core records `obs_sha256` (§6), the label becomes "✓ identical to what the agent saw" or "✗ differs".
- **Acceptance test:** a scripted run of `act` commands captures the live stdout, then `view` must reproduce the same text for each group.

  The draft-1 test, comparing against `project agent-timeline`, was vacuous. That projection never replays and prints no observation (`agent.rs:393-440`).

### 2.5 Notes shown

The NOTES block isn't pure:
- the reader reads the live notebook file (`notebook.rs:319-340`);
- `status()` re-checks claims against the *current* runs dir.

So the page shows:
1. **The entries:** the notebook entries whose `created` ≤ the group's `wall_start`. `created` has second resolution and the notebook is append-only, so this set is exact up to that resolution.
   - The notebook comes from the recorded `--notebook` argv, or from spec 0's `header.memory.notebook` once it lands.
   - For probe and relay studies, the per-session snapshots `run/notebooks/<cell>-….pre.jsonl` and `.post.jsonl` already hold it.
2. **Each entry's status tag,** marked "as of now". The tag at the time can't be recomputed, because `check_claim` reads the runs dir as it is today.
3. **A note-kind label slot** for the planned LLM-judge note-kind eval:
   - The kinds are general mechanics, level route, caution and prior knowledge.
   - Each label is shown as a chip marked "LLM judge, advisory", with the judge model.
   - Where the labels are stored is the eval's decision; the page reads whatever file it writes.
   - No label means no chip, so Phase 1 works before the eval exists.

### 2.6 Study page (`view STUDY_DIR`)

Studies have no manifest. Phase 1 reads what exists, and never computes a statistic or a per-run metric that a script defines.

- **Ledger:** both schemas.
  - The relay/probe `ledger.jsonl` (`study, arm, k, seed, run, parent_run, parent_tick, acts, end_tick, cost, models, status, notes_before, notes_after, git_commit, binary_sha256, prompt_sha256, …`).
  - The older `ledger-*.jsonl` (`arm, cid, run, cost, cost_src, models, status, ingest_rc, replay_rc`).
  - Ledger `run` paths are absolute, so they are resolved by basename within the game's `runs_dir`.
- **Cells:** grouped by the ledger's `arm`. For the notes probe these are the 7 real cells (A-none, A-matched, A-haiku, B-none, B-matched, B-presence, B-haiku), shown under their checkpoint stratum (`plan.tsv` `ckrun, cktick`). Strata are never pooled.
- **Per cell, computed by the page:**
  - only counts and sums the scripts also use: n planned (`plan.tsv` rows), n `status == ok` (the inclusion rule), INVALID counts by kind, and cost;
  - a strip plot with one dot per run, using a metric from `probe-rows.json` (e.g. `rank`, `deaths`) and never one the page derives;
  - each dot links to that run's page.
- **Results:** the script output shown verbatim:
  - `run/probe-analysis.txt` (block-a: `table-*.md`) as preformatted text;
  - the hand-written report (`reports/<study>.md`), shown as plain text in Phase 1, with run ids linkified by the run-id pattern `\d{8}T\d{6}Z-s\d+[-\w]*`.
- **The preregistration:** shown when the report names it, e.g. `playtrace/docs/notes-probe-2026-11-28.md`. That file says the primary is `progress_rank` by exact Mann-Whitney per checkpoint, Bonferroni-read at 0.025.
- **Spend vs cap:** the ledger's summed `cost` against the cap, when a script recorded one.
- **Study manifest:** when the core spec's study manifest exists (draft 3), the page reads cells, strata, primary, inclusion and cap from it, and shows its hash. That manifest replaces the `study.json` this spec proposed in draft 2. Otherwise the page falls back to the ledger and `plan.tsv` as above.
- **Notes by kind per cell:** a slot for the note-kind eval's counts per cell (pre and post), labelled "LLM judge, advisory". It stays empty until the eval writes its output.
- **Generation:** `view STUDY_DIR` also generates each listed run's page. That is n replays: about 56 × ≤3 s for the probe, under 3 minutes (a guess from the measured timings).

### 2.7 What Phase 1 deliberately leaves out

- Running anything.
- Rendering frames.
- Markdown rendering.
- Home, Compare, a separate Notebook page, the Reports index.
- The playtest report and regressions.

Each comes back in a later phase only if Phase 1 use shows the need (§7).

### 2.8 Page safety (applies to static pages too)

- **Data:** embedded as JSON in `<script type="application/json">`, with `<` escaped as `<`.
- **Untrusted text:** command text, notebook `fact`, judge `defects`, event `data` and report text are all agent- or LLM-written. They are inserted with `textContent` only, never `innerHTML`.
- **Links:** linkified run ids are built as DOM nodes.
- **CSP:** a `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'self' 'sha256-…'; style-src 'self' 'unsafe-inline'; img-src 'self'; base-uri 'none'">`.
- **External assets:** none.
- **Paths:** pages contain run-relative paths only. They include no absolute home paths, no renderer stderr, no `playtrace.toml` values, and no header `settings` values except known keys (`levelset`, `character`, …).
- **Transcripts:** governed by the run's data policy (§2.3a).
  - Without a policy, or where `view` isn't granted, nothing from `cycle/prompt.txt`, the `claude.json` `result` or the `agent-otel.jsonl` bodies enters a page. Only the `agent.jsonl` lengths and counts are shown.
  - Text shown under `view` is treated as untrusted and inserted with `textContent`, like any other agent-written text.

---

## 3. Later screens (Phase 2+)

### 3.1 Actions and frames on demand: `playtrace serve` (Phase 2)

Phase 2 is built only if the owner asks for in-page buttons. It serves the same pages, plus POST actions that call the CLI (§5), plus frames rendered on request. Security is in §4.3.

**Frames: what exists**
- The core calls the game's `[renderer] frames` command (`render.rs:46-57`). That replays the whole run per invocation, and for the private game it launches LÖVE (`open -W -g -n`).
- `render.rs` does **not** verify hashes. Verification is the renderer script's job (nxengine's toml says it fails on a hash mismatch), or `storyboard` replays first.
- `invoke` deletes and rewrites `frames-render.log` each call (`render.rs:20-23`). That log therefore can't vouch for older PNGs.

**Frames: the rules**
- Frames are rendered in batches, behind a button, never on GET.
- A per-frame provenance sidecar (`frames/<tick>.json` with the hash checked) is a core ask (§6). Until it exists, frames are labelled "rendered, not hash-checked".

**Per-game frame status**

| game | renderer | `layout` |
|---|---|---|
| private game | ✓ (real LÖVE, backgrounded) | ✓ |
| nxengine-evo | ✓ (`run.sh --frames`, dummy SDL + `SDL_RenderReadPixels`) | ✓ |
| sdlpop | requested (owner, 2026-11-28): a deterministic PNG per tick from the replay, also for agents debugging the harness (frame vs text at the same tick); frames never reach blind players. Expected to be small: the adapter runs `draw_game_frame` into software surfaces under the dummy driver, and `prince --screenshot` works headless (`sdlpop/PLAYTRACE_NOTES.md` L50-52, L84, per the replay review) | ✗ |
| mari0, hawkthorne | ✗ (`love.stub` draws no pixels; needs a real-LÖVE renderer like the private game's) | ✓ |

### 3.1a Adapters and health (when asked)

**The job:** see installed adapters and engine SDKs and whether they are healthy. This is D4, and O's home-page job.

**Sources:**
- each game's `playtrace.toml`: adapter name, `[renderer]` present, `runs_dir`;
- the newest run header: `game_version`, `protocol`, `build.adapter`, `core`;
- the vendored SDK note (`mari0/tools/playtrace/sdk/VENDORED.md`), when present.

**Gaps:**
- `lint` prints to stdout only (`lint.rs:138-175`), so health needs a `lint --json` file, or the page offers the command to copy.
- No command lists the installed games, so game roots are passed explicitly.
- Protocol versions are mixed: adapters send `playtrace/0` while PROTOCOL.md says `/1` (unchecked).

Health could be a section of `view GAME_DIR` once `lint --json` exists.

### 3.1b Models and servers (slot; the resource is coming from the owner)

**The job:** see which models the rig can use and which ones each run used. This serves O and D, especially when picking a player or planner.

**Shows:**
- **configured providers and models:** name, provider, local or remote, and the data policy (view, store, train) for each;
- **detected local servers,** such as Ollama: endpoint, the models it serves, reachable or not at generation time;
- **models used per run:** a per-run column on the game page, already derivable from `agent.jsonl` `model_request.model`, plus autoplay `policy` and `planner` names from `autoplay/config.json`. Clicking a model filters the runs that used it.

**Source:** the model and server inventory resource, owned by the owner and core and served through `backend.md`. Until it exists, the page shows only the models used per run, from the run files.

**Safety:**
- The page never shows API keys, tokens or full endpoint URLs with credentials.
- Configured entries appear by name, as the §4.3 rule already requires for `plugins/players.toml`.
- Detecting local servers is the backend's job, not the page's: a static page makes no network calls.

### 3.2 Compare forks (when asked)

- **Grouping:** by `(parent run, parent tick)`. Children forked at different ticks aren't compared at one origin. Parents can themselves be forks.
- **Shown:** the first differing *input* tick, the first differing *event* tick, and the gap between them. The game is deterministic from the fork, so all divergence comes from the agent's inputs.

### 3.3 Notebook page (when asked)

**Source:** `playtrace notes <game> --notebook NB --json --check --all`. Status tags are `[checked: ok]`, `[contradicted: saw X]`, `[unchecked]` and `[old build]` (`notebook.rs:246-262`), marked "as of now".

**Shown:**
- replace and retract chains;
- evidence `run@tick` links;
- per-session pre/post diffs.

### 3.4 Playtest report (Phase 3, the private game first)

**The deliverable:** a Markdown file committed in the game repo. It is written by `playtrace report <GAME_DIR> [--runs …]`. The HTML pages are only the drill-down. This is the antidote to "dashboards nobody opens".

**Report sections,** after Bromley and PlaytestCloud (§A.1):
1. **Aim and context:** what the agents were told, presets, facts channels, models, build, n.
2. **Executive summary:** prose, top issues, one recommendation.
3. **Issues:** for each, intended vs actual and the evidence.
   - *Intended* needs a developer-written `intent` line per challenge. Without one, the issue says "no intent recorded".
4. **Unvisited places:** a separate list, never counted as issues and never called "unreachable".
5. **What we couldn't test:** difficulty, fun, reachability, and anything no run reached.
6. **Limits:** agents aren't players. Skill, the lack of memory and identical prompts make frequencies agent artefacts.
7. **Advisory: LLM judgments.** From `reviews/<aspect>/<judge>-*.json`, labelled "LLM judge, advisory" with model and k, with `capped` shown. Never merged into the issues. This follows the owner's own note: AI testers said "finished" 3 times out of 3 when he called it a prototype.

**Three evidence tiers,** each labelled on every line:

| tier | examples | wording |
|---|---|---|
| **recorded fact** | a death event at a place, `same_outcome` from `check --counterfactual` | "verified (replay)" |
| **heuristic check** | `stuck` (`stuck_s`), `dead_walk`, `claims`, `hud_words`, `contrast` (thresholded, `check.rs`) | "check: <name> (threshold shown)" |
| **derived** | pass rates, ranking | "derived from N runs of <models>" |

**Issue rules**
- **No composite severity** until it is calibrated. Each issue shows three columns:
  - distinct runs affected / n;
  - the repeat-death share (the same run dies here again);
  - a human-baseline pass (the owner plays the route once in the recorded-run format; "agent-limited" if he passes where agents die 10 of 10).
- **Minimum n:** under 5 runs, the report shows no ranking.
- **"Reproduced" means independent evidence only:** k distinct runs, seeds or models hit the same place × reason, or forks at T−m with scripted varied inputs hit it again. Replay determinism is never called reproduction.
- **Softlock:**
  - A `stuck`/`dead_walk` hit is "agent stalled".
  - It becomes "softlock" only after an escape probe: forks from the stuck tick with a fixed scripted input set (not an LLM) all fail to leave the state.
  - lmgame-Bench's 100-steps-unchanged termination (§A.3) is the precedent for the stall signal.
- **Funnel:** "agent pass rate per place", with models and n in the table header.

**Report tiers by adapter support,** stated at the top of the report:

| tier | contents | needs |
|---|---|---|
| T0 | tables by place, challenge and reason | any adapter |
| T1 | plus frame strips | a renderer |
| T2 | plus a death map | positions and a `level_map` export |

A report never draws points without a map. A new game is viable at T0 on day one.

### 3.4a Human playtest feedback (owner request, 2026-11-28)

**Context:**
- The SDLPoP adapter session is prototyping live recording of human play as a normal, replay-verified run. Human runs get the same pages and metrics as agent runs, with `header.agent.source = human`; the field name follows the recording session.
- This section covers feedback the human leaves while playing and afterwards. The private game's human baseline (§8 Q5) uses the same flow.

#### Capture

- **At a pause.** The recorder offers a short prompt whenever the player pauses. It asks at most two questions, so play isn't broken up (a light version of think-aloud, §A.1). The answer is linked to the run and the pause tick.
  - The prompt itself is the recording session's UI, for example a terminal prompt or a small native text box.
  - This spec fixes only what gets stored.
- **At the end of a run:** the full question set, linked to the run's end tick.
- **Between runs:** `playtrace feedback RUN [--at T]` asks the same questions in the terminal, or opens `$EDITOR` on a template. It can be run at any time after the run.
  - The static viewer can't save anything, so in Phase 1 its run page shows that command, with `--at` filled in from the selected tick, for copying.
  - A form in the page comes with the later local server, as the `feedback.add` action.
- **Voice:** spoken answers go through the OS's built-in dictation, which on macOS works in any text field, Terminal included. Nothing is built for speech-to-text. Answers are free text, and long rambling answers are fine.
- **Optional answers:** every question can be skipped, and an empty answer is stored as skipped, not as "no problem".

#### The question set

The set lives in one versioned file, `playtrace/feedback/questions-v0.toml`, with one id per question. Changing any wording means a new version. Every stored answer records the set's version and the question id.

**At a pause** (a light think-aloud):
- `p1`: "What are you trying to do right now?"
- `p2`: "Anything confusing, broken or unfair here?"

**End of run, standard post-session** (after Bromley's intended-vs-actual framing and PlaytestCloud's post-session survey, §A.1):
- `e1`: "What was the hardest part, and where was it?"
- `e2`: "Where did you get stuck, and for roughly how long?"
- `e3`: frustration 1-5 and difficulty 1-5 for each section. The sections are pre-filled from the places the run visited (its `scene`/`room_enter` events), so the ratings line up with the agent funnel.
- `e4`: "What was confusing or broken?"
- `e5`: "What would you tell a new player before they start?"

**End of run, model-vs-human mirror.** These questions use the same ids and wording as the agent's reflection prompt (core spec 0 §4.1, reflect-self), so human and agent answers can be compared one to one. The text lives in one file that both read, never in two copies.
- `m1`: "What did you learn that changed how you played?"
- `m2`: "What killed you, and why?"
- `m3`: "Does this remind you of a game? Which, and how?" This matches the note-kind "prior knowledge" label.
- If the core spec's reflection wording differs, the core spec wins, and the mirror set copies it.

**Rules for the set:**
- No leading questions. Don't ask "was the jump too hard?"; ask where it was hard.
- The order is always the same.
- Ratings come after the free questions, so the free answers aren't anchored by the numbers.
- **The fixed set is the default** at pause and at the end (owner, 2026-11-28). It stays comparable across runs, and with the agent's reflection prompt.

#### Optional short interview (owner, 2026-11-28)

**What it is:** an optional LLM interview that drills into one run. It runs after the fixed set, never instead of it.

**How it starts:**
- The owner opens it with `playtrace feedback interview RUN`, or later from a page button.
- The viewer can also suggest it when the run shows a notable pattern:
  - a death cluster: 3 or more deaths at one place;
  - a stuck stretch: a `stuck` or `dead_walk` hit;
  - a regression: an issue still occurring on a new build (§3.5).

  The suggestion is a line with the command to copy. Nothing starts on its own.

**What the interviewer asks:**
- Grounded follow-ups built from the run's own events, each quoting a time and a place. For example: "Around 0:42 you died 3 times at the gate in room 2; what were you trying?"
- 3 to 5 questions, then it stops. The human can end it at any point.
- One question at a time. A follow-up may build on the previous answer, but never suggests a cause ("was the jump too short?"). It asks what happened and what the player was trying to do.

**What the interviewer sees:**
- The run's events: deaths, places, `stuck` hits, timestamps.
- The run's derived summary, from the same backend as the viewer.
- The human's answers so far: the fixed set plus this interview.
- **Nothing else:** no agent runs, agent notes, agent reflections, playtest-report issues or judge output. That keeps it from leading the human toward what agents found.

**Output:**
- One `feedback.jsonl` line per question and answer, with `source: interview`.
- The interviewer's question text is stored in a `question` field, since it isn't from the fixed set. The line also records the interviewer's `model` and `prompt_sha256`.
- `tick` is the event tick the question was grounded on.
- The raw Q&A is kept, and it goes through the same structurer as every other answer.

**Rules:**
- The interviewer's model is subject to the run's data policy (it must allow `store`).
- It is a paid action, so the page shows its estimated cost.
- Interview answers are never mixed into the fixed-question comparisons (`e3` ratings, the `m1`-`m3` human-vs-agent table). They are shown as their own block.

#### Storage: `<run>/feedback.jsonl`

`feedback.jsonl` is append-only and separate from the notebook. It is grounding and evaluation data, not agent memory. One line per answer:

```json
{"id":"f-…","by":"human","source":"pause|end|later|interview","tick":1234,"set":"questions-v0","q":"e1",
 "raw":"the guard in room 3, I kept turning instead of drawing the sword","created":"2026-11-28T10:00:00Z",
 "structured":null,"corrected":null}
```

- **`structured`,** filled later by the structurer (see Structuring below): `{model, prompt_sha256, created, items:[{issue, place, tick, severity, category}]}`.
- **`corrected`:** the owner's edits to those items, field by field, with a time.
- **`raw` is never changed or removed.** Corrections are added alongside it.
- **Never shown to agents.**
  - `by: human` counts as told.
  - The agent-side readers (`act`, `notes`, reflection and recap) never open `feedback.jsonl`.
  - A test asserts that no `act` output in blind or strict mode contains feedback text.
  - Showing feedback to an assisted agent would need an explicit told channel, and none is planned.
- **Privacy.** This is the owner's own words. It stays in the run dir on this machine.
  - The structurer's model receives it, so the run's per-model data policy (§2.3a) applies to that model. Structuring is refused when the policy doesn't allow `store`.
  - Before any run dir is committed to a public repo, `feedback.jsonl` needs the owner's review, like any personal text.

#### Structuring (advisory)

- **What it does:** `playtrace feedback structure RUN` (later: `feedback.structure`) sends each raw answer to an LLM. The LLM returns items `{issue, place, tick, severity, category}`.
  - `category` is one of `bug`, `confusing`, `difficulty`, `controls`, `feel` or `other`.
  - `severity` uses Bromley's three questions (§A.1), each answered from the text, or left `null` when the text doesn't say.
  - `place` and `tick` are filled from the answer's own tick, and from places named in the text, which are checked against the run's visited places.
- **Labelling:** every structured item says "LLM-structured, advisory" and sits next to the raw text. The raw text is always one click away and is never hidden behind a summary.
- **Calibration:**
  - The owner corrects items in the run page (later: the form; Phase 1: `playtrace feedback correct RUN ID field=value`).
  - Agreement is field-level matches over corrected items, per model and prompt hash.
  - It stays advisory until it passes the bar in §8 Q6.
  - The reason for caution: earlier AI judges here overrated. Sonnet testers said "finished" three times out of three, while the owner called the game a prototype.
- **Cost:** structuring is an action, never run on read, and it shows its estimated cost.

#### Where feedback is shown

- **Run page:**
  - a speech-bubble mark on the timeline at each answer's tick;
  - a *Feedback* tab in the group view with the raw text, any structured items (labelled advisory) and any corrections;
  - end-of-run answers in the run header panel.
- **Playtest report (§3.4):** a "Human feedback" section per place.
  - It quotes the raw text, gives the frustration and difficulty ratings, and lists structured issues as advisory.
  - It sits next to the agent numbers for the same place.
  - The human-baseline column (pass or fail, from the human run's events) is a recorded fact.
  - The ratings are the human's opinion, labelled "human rating".
- **Human vs agent:** a table by mirror-question id (`m1`-`m3`). It sets the human's answer beside each agent session's reflection answer for the same game and level.
  - Raw text only; no score is computed.
  - Any later comparison metric is an eval decision for the core and memory study, not something the UI does.

**Backend resources** (for backend.md):
- `feedback.list {run}` (read);
- `feedback.interview {run}` (an action that costs money; its context is restricted to that run's events and the human's answers);
- actions: `feedback.add {run, tick?, set, q, text}`, `feedback.structure {run}` ($), `feedback.correct {run, id, fields}`;
- `run.timeline` marks gain `feedback`;
- `run.group` gains `feedback[]`.

**Phase:**
- Capture via the CLI, storage, and display in the viewer arrive with the human-recording prototype. That is the next step after Phase 1, and it can come sooner if the recording lands first.
- The in-page form arrives with the local server.
- Structuring and its calibration arrive with Phase 3.

### 3.5 Regressions (Phase 4)

**What exists:** `replay --against-head` (`main.rs:566-592`), which shows whether a recording still replays.

**What's missing:** a re-check of each *issue* on HEAD. It replays the issue run's inputs on HEAD, re-extracts events and checks, and marks the issue fixed, still occurring, or not comparable (the hash diverged before the issue tick). This is RITE's verify-fixed loop with deterministic evidence, and it needs a core command (§6).

---

## 4. Tech recommendation

### 4.1 Phase 1: a static generator in the core binary

| option | for | against | verdict |
|---|---|---|---|
| **`playtrace view` → self-contained HTML, opened with `open`** | no server, port, token, CSRF or rebinding surface; reuses `Run::replay` and the core types in-process; one replay per run, measured at 0.3-7.3 s; no new crate | pages are snapshots (finished runs don't change); no buttons; no on-demand frames | **Phase 1** |
| `playtrace serve` + static page | buttons, on-demand frames, live refresh later | an HTTP crate plus the whole of §4.3; nothing in Phase 1's done-when needs it | **Phase 2, if asked** |
| one generic `viewer.html` loading files via a picker | zero core code | can't replay, so no observations, and observations are the main need | rejected |
| the existing Markdown projections only | exist today | `agent-timeline` has no observations; no tables, no plots | rejected; kept as CLI tools |
| desktop app (Tauri/Electron) | an icon | packaging and a second toolchain, for what a browser tab already does | rejected |
| Python app (Streamlit/Marimo) | the study scripts are Python | a second runtime; replay would shell out | rejected |
| embed Rerun or Inspect AI viewers | free scrubbing / transcript UI | npm or a Python runtime, version churn, no study page or arm view | rejected as the UI; possible exports (§A.4) |

**Implementation notes**
- The page is one HTML template plus one JS file and one CSS file, embedded with `include_str!`. The JS is inlined into the output with a CSP hash, so the page works from `file://`.
- Charts are inline SVG (one strip plot, one timeline). No chart library and no Markdown crate in Phase 1.

### 4.2 Where the code lives

- `playtrace/src/view.rs` and `playtrace/ui/`, in the core repo, so the pages use the core's own `Header`, `Run` and notebook types.
- The crate has no `lib.rs`, so a separate binary couldn't depend on it anyway.

### 4.2a Shared backend: one resource per screen

`docs/playtrace-ui/backend.md` defines one backend shared by the static viewer, the later server and the operator MCP tools. It lives on the agent-UX session's branch, `claude/playtrace-agent-ux-spec-025926`. Each resource is one Rust function in `playtrace/src/api/`, and each is also `playtrace api <resource> --json`. `view` calls the same functions in-process and embeds their JSON.

The names below were agreed with that session on 2026-11-28. The field lists for each resource were sent to it and will be reflected in its next draft.

| screen | resource |
|---|---|
| game page (§2.2) | `runs.list {game, filter?}` |
| run page (§2.3) | `run.show {run}` (header, effective config, hashes, replay badge, copy commands); `run.timeline {run}` (marks, command groups); `run.group {run, group}` (observation, notes shown, events, checks, model turns, frame refs) |
| study page (§2.6) | `study.show {study}` |
| adapters and health (§3.1a) | `games.list`, `game.show {game}` |
| models and servers (§3.1b) | `models.list` |
| compare forks (§3.2) | `forks.list {run}` |
| notebook (§3.3) | `notebook.show {game, notebook?}` |
| playtest report (§3.4) | `report.show`; `report.write` (later) |
| actions (later) | `run.start {config_toml}`, `study.start {manifest}` (cap and confirm), `frames.render {run, ticks}`, `note.add`, `cost.status` |

**Ids:**
- game: the `playtrace.toml` dir basename;
- run: the run-id regex;
- study: the dir basename;
- group: an index within the run.

**Rules for the backend:**
- Replay once per run for every group's observation tick, and cache the result.
- Reads never spawn renders.
- Never return config argv, absolute home paths or renderer stderr.
- Mark agent- and LLM-written strings as untrusted.

The derivation rules in §2.2-§2.6 (deaths after the fork tick, command groups, inclusion `status == ok`, and the rest) belong in the backend, so the static viewer, the server and MCP all give the same numbers.

### 4.3 Phase 2 `serve`: hardened design (from the security review)

**Binding and access**
- Bind `127.0.0.1` on port 0 (ephemeral).
- Print `http://127.0.0.1:PORT/?token=…`, Jupyter style. The token is per launch, never served without it, and never logged.
- After the first hit, set an `HttpOnly; SameSite=Strict` cookie.
- **Every request,** GET included, needs the token or cookie, compared in constant time.
- Reject a `Host` that isn't exactly `127.0.0.1:<port>`, any `Sec-Fetch-Site: cross-site`, and a mismatched `Origin`. Send no CORS headers.
- Other local users can reach 127.0.0.1, and the token is what stops them. This matches the daemon socket's posture (0700, uid-checked, `daemon.rs`).

**Side effects**
- GET never spawns anything. Replay-backed reads and renders are POST, under a global limit of one at a time, and a per-run lock.
- Refuse a run whose daemon socket is live. Two renders of one run collide on `frames/` and on the render log.

**Paths**
- Requests never carry paths.
- Paths are built server-side from validated parts: the game index from the registry, the run id matching `^\d{8}T\d{6}Z-s\d+[-\w]*$` (which also blocks a leading `-`), and the tick as a u64.
- Serve only an **allowlist** of filenames: `trace.jsonl`, `wall.jsonl`, `agent.jsonl`, `inputs.jsonl`, `hashes.jsonl`, `checks.json`, `counterfactual.json`, `cycle/replay.log` (last line), `frames/<u64>.png`, `reviews/*/*.json`, ledgers, `probe-rows.json`, `probe-analysis.txt`, notebooks, `reports/*.md` by listing id.
- Canonicalize, then require `starts_with(canonical root)`.

**Config and secrets**
- Never serve config values. Secrets can sit in argv arrays (`plugins/players.toml`), where key-name masking can't find them.
- Expose only derived facts: `has_renderer`, the adapter name, the `runs_dir` basename.

**Actions**
- `std::process::Command::arg` only, never a shell.
- The preset comes from an allowlist, and free text (a note body) goes after `--`.
- Any action that calls a model shows the estimated cost and needs a confirm.
- Study spend stays enforced by the existing ledger cap (`relay_lib.py total`).

**Headers**
- `Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'`.
- `X-Content-Type-Options: nosniff`.
- `.md` and `.log` are served as `text/plain`.

**Crates and rendering**
- `tiny_http`, synchronous and small, used with one thread per request. Its maintenance is UNVERIFIED and must be checked before adoption.
- `axum` only if live tail or SSE is ever wanted, since it pulls in tokio.
- If Markdown is rendered, use `pulldown-cmark`, with every `Event::Html`/`InlineHtml` mapped to escaped text and links limited to `http`, `https` and relative.

---

## 5. Reproducibility: the UI has no state of its own

- **Pages are a pure function** of the run or study files plus the core version. The page footer prints the core sha and the generation time.
- **Every action is a CLI call.** Phase 1 offers copy buttons only. In Phase 2 a button builds the argv for the same `playtrace` binary, shows it, then runs it.
- **What the run records is what the CLI records:** settings in the header, per spec 0 §1.2. The UI can't pass anything the CLI can't, so a run started from the UI and one started from a terminal are the same.
- **No hidden config.** Game roots are command arguments.

| UI action | CLI | phase |
|---|---|---|
| fork at tick | `playtrace fork RUN --at T` | 1 (copy) |
| frames for a range | `playtrace bundle RUN A-B --frames-every N`, then re-run `view` | 1 (copy), 2 (button) |
| verify replay | `playtrace replay RUN` | 1 (copy), 2 |
| Perfetto timeline | `playtrace export-perfetto RUN` | 1 (copy) |
| run checks | `playtrace check RUN` (rewrites `trace.jsonl`) | 2 |
| lint | `playtrace lint GAME` | 2 |
| start a run / autoplay | the form writes a run config file (core spec 0, draft 3), shows it and its hash, then calls `playtrace new` with that file; no raw flags | later (local server) |
| add a human note | `playtrace note RUN --by human --notebook NB -- "text"` | 2 |
| judge a range ($) | `playtrace judge RUN --aspect A --judge J` | 3, cost confirm |
| playtest report | `playtrace report GAME` | 3 |

---

## 6. Asks of other sessions

**Needed for Phase 1's honesty (small, additive fields; no new flags):**

| ask | owner | why |
|---|---|---|
| `obs_sha256` plus a `group_end: true` marker on the last `wall.jsonl` line of each command | core | proves a reconstruction is what the agent saw, and gives exact command groups |
| a per-input-line record for `session` and autoplay decision ticks (the stdin line, or the decision index) | core | makes those runs reconstructible. They are 99% of SDLPoP wall lines |
| memory, notebook, preset and who recorded in the header | core (already spec 0 §1.2) | notes shown, and filters |

**Parked (ask when the phase starts):**
- **The SDLPoP `[renderer] frames` command:** requested from the sdlpop adapter session (owner, 2026-11-28). Once it lands, the run page shows SDLPoP frames wherever `frames/` exists, and the copy-command for a range renders them.
- **The per-model data policy** (view, store, train) and a stored turn log, both in the core spec. The *Model turns* tab needs them.
- **Phase 2:**
  - a frames provenance sidecar (core);
  - the study manifest is now the core spec's (draft 3). The fields the study page needs, for the core session to check against: `study, game, cells[{arm, stratum, ckrun, cktick, notebook}], shuffle_seed, prereg_path, prereg_sha256, inclusion, primary, analysis{script, output}, ledger, report, cap_usd, git_commit, binary_sha256, prompt_sha256`.
- **Phase 3:**
  - positions at death plus a `level_map` export (private game's adapter first);
  - a real-LÖVE renderer for mari0 and hawkthorne (low priority, since Mari0 learning studies are stopped);
  - `playtrace report` (core);
  - per-challenge `intent` lines (game repo).
- **Phase 4:** an issue re-check on HEAD (core).

---

## 7. Phases and effort

The effort figures are guesses for one person with an assistant. Re-estimate after the first page exists.

| phase | scope | effort (guess) | done when |
|---|---|---|---|
| **1** | `view` for game, run and study (§2) | ~4 days: run page 2, study page 1, game page 0.5, safety and the acceptance test 0.5 | the owner opens the memory-study pilot (or the notes probe) and, without an assistant, says how many runs per cell were valid and what they cost, where a chosen run died, and what the agent typed, saw and was shown in the notes before that death; and the acceptance test of §2.4 passes for 3 `act` runs in 2 games |
| 2 (if asked) | `serve` with §4.3; buttons for the non-$ actions; frames on demand; compare and notebook pages | ~1 week | the owner starts a preset run and renders frames for a death from the page |
| 3 (roadmap step 4) | `playtrace report` with §3.4; T0 for the private game, then T1 | ~1-2 weeks | the owner fixes one real private-game bug found from the report, without an assistant |
| 4 | the regression re-check | ~1 week, after the core command | a fixed bug shows as "fixed" and an untouched one as "still occurring" on a new build |

**Order:** Phase 1 serves the current thread, reading the memory study. Phases 3-4 wait for roadmap step 4.

---

## 8. Open questions for the owner (each with a recommendation)

**Answered by the owner on 2026-11-28 (relayed by the parent session):**
1. **`view` is allowed under the flag stop.**
2. **Phase 1 is built right after the memory-study pilot,** and the pilot's runs are its first data and its done-when. The pilot runs through the relay, so through `act`, whose argv is recorded. The Observation tab therefore works for it even before `obs_sha256` lands.
3. **Transcripts:** the "never show" rule is replaced by a per-model data policy in the run config, with view, store and train permissions. The owner confirmed it on 2026-11-28, and the core spec is adding it. The run view follows it (§2.3a).
4. **The SDLPoP frame renderer: yes.** The sdlpop adapter session has been asked for a deterministic PNG per tick from the replay. It also serves agents debugging the harness (frame vs text at the same tick). Frames never reach blind players.

**Still open:**

5. **Phase 3 human baseline:** will you play each private-game route once in the recorded format, so the report can tell "agent-limited" from "hard for players"?
   *Recommended: yes, one playthrough per level.* Without it the report can only show agent pass rates, never difficulty.
   - The baseline uses the human-feedback flow in §3.4a: a recorded human run, plus pause prompts and the end-of-run question set.
6. **Calibration bar for the feedback structurer (§3.4a).**
   - *Proposed, owner to confirm:* the same bar as the note judge, about 20 owner-corrected items with field-level agreement of at least 80%.
   - It is re-measured whenever the structurer's model or prompt changes.
   - Until the bar is met, every structured field says "LLM-structured, advisory".

Decided in the spec, not asked: read-only first (yes), composite severity (no, until calibrated), and downloads (Phase 1 needs no new crates or assets; Phase 2's `tiny_http` is decided then).

---

## 9. Changes from draft 1 (review, 2026-11-28)

**Owner answers (2026-11-28, applied in draft 2.3):** `view` is allowed under the flag stop; Phase 1 is built after the pilot; transcripts follow a per-model data policy (§2.3a); the SDLPoP renderer is requested.

**Owner decisions (2026-11-28, applied in draft 2.2)**
- **Phase 1 is the static viewer.** The point is to settle the look and feel first.
- **Starting runs comes later,** through a small local server: Rust plus htmx or a reactive frontend, decided then. §4.3's hardening still applies.
- **Settings come from declarative config files.** A run config and a study manifest are hashed into the header. The run page shows the effective config and its hash, and the "start run" form writes a config file.
- **Note-kind labels:** the run and study views have slots for them, marked advisory.

**Blockers fixed**
- **Phase 1 is a static generator, not a server.** Why-auditor and security, with measured replay times from replay-and-data. The product lens backed `serve` but asked for a file the developer reads, which the generator and `report` give.
- **Command groups replace "one wall line = one act".** `session` and autoplay runs are marked not reconstructible (replay and data).
- **The acceptance test now compares against live `act` output.** `agent-timeline` has no observations (replay and data).
- **The study page uses the real cells, strata, primary and inclusion rule** and shows only script numbers. The draft-1 `study.json` example contradicted the preregistration (replay and data).
- **"Reproduced N/N" is renamed** "replay-deterministic". "Reproduced" now needs independent runs or seeds (product).
- **No composite severity.** Three columns, a minimum n and a human baseline replace it (product).
- **GET never spawns, every request needs a token, paths come from an allowlist built server-side** (security, for Phase 2).

**Should-fix items applied**
- Per-call flags recovered from the recorded argv.
- Notes shown from `created` ≤ the act time, with tags marked "as of now".
- Deaths counted after the fork tick.
- A "steps" column, the end tick from inputs, the replay badge from `replay.log`, and the cost join via `tool_call.acts`.
- Frames aren't hash-checked by `render.rs`.
- The `pin::resolve` side effect is stated.
- Evidence tiers; softlock only after an escape probe; agent pass rate; full report sections; T0-T2 report tiers; D marked as a future persona.
- No config values served; untrusted text escaped; CSP.
- Prior-art rows added and the Rerun row corrected.

**Cut from Phase 1 (why-auditor)**
- Home, Compare, Notebook and Reports pages.
- `.ui-actions.jsonl`, `lint --json`, `study.json` (now parked with its full field list), and Markdown rendering.
- The effort figures are now labelled guesses.

---

## Appendix A. Research: what is standard and what to copy

Sources were read through web search and page fetches by research subagents on 2026-11-28.
- **UNVERIFIED** marks a claim no source confirmed.
- "(secondary)" marks a mirror or a summary.

### A.1 Human playtesting and games user research (GUR)

**Methods and what each produces**
- **RITE** (Microsoft Game Studios, about 2002): fix a clear problem after one participant, then retest to show the fix worked. Output: issues, each with a verified-fixed status. https://en.wikipedia.org/wiki/RITE_Method
- **Think-aloud with video:** a recording, a transcript and timestamped notes. PlaytestCloud ships think-aloud audio and a transcript per session. https://help.playtestcloud.com/en/articles/1148747-playtestcloud-101
- **Questionnaires** (PENS, GEQ) give scale scores, not issues, and their validity is debated (https://game-evaluation.github.io/questionnaires/repository/pens.html, https://www-users.york.ac.uk/~pc530/pubs/Denisova_CHIPLAY16.pdf). They don't apply to agents.
- **Telemetry, heatmaps and funnels:**
  - Halo 3 tracked where each tester was and where they died, and found an over-strong enemy and a lava pit (https://wirednews.pages.dev/2007/08/ff-halo-2, secondary).
  - Bungie published kill and death heatmaps (https://gamesradar.com/where-not-to-stand-in-halo-3).
  - Valve published per-level death maps for HL2 Episode Two (https://jilltxt.net/death-maps-from-half-life-2/, secondary).
  - Valve's GDC 2009 playtesting talk (https://cdn.fastly.steamstatic.com/apps/valve/2009/GDC2009_ValvesApproachToPlaytesting.pdf): the PDF text wasn't extracted, and the heatmap content comes via https://pentadact.com/?p=229 (secondary).
- **FTUE and difficulty:** onboarding as a funnel, with completion rate and time-to-complete per early level. https://unity.com/how-to/10-first-time-user-experience-tips-games, https://create.roblox.com/docs/production/game-design/onboarding
- **TRUE** (Microsoft, Kim et al., CHI 2008, doi 10.1145/1357054.1357126) combines instrumentation with HCI methods. Only the citation was confirmed; the details are **UNVERIFIED**.

**What a report looks like**
- **Bromley's structure:** a one-page summary; context; issues grouped by mechanic, each with intended vs actual experience, cause and impact; next steps; raw data in an appendix. Clips are the evidence, and the report must stand alone. https://gamesuserresearch.com/how-to-write-a-games-user-research-report/
- **PlaytestCloud's template:** aim, methods, executive summary, then findings, each as Finding → Reasoning → Action. https://start.playtestcloud.com/blog/writing-a-playtest-report/
- **Severity (Bromley)** runs Critical to Low, set by three questions: is it core, is it hard to overcome, is it persistent. He warns against ranking qualitative findings by frequency. https://gamesuserresearch.com/how-to-prioritise-playtest-issues-and-player-feedback/
- **Published Riot, Ubisoft or Player Research report templates:** none found (**UNVERIFIED**).

**Services**
- **PlaytestCloud** (https://help.playtestcloud.com/best-practices/analyzing-your-first-playtest, https://help.playtestcloud.com/en/articles/1287860-annotations-101):
  - a video player at 0.25-5×, with a timeline split by session;
  - timestamped annotations with #tags and filters;
  - PDF and CSV export, and a view-only link;
  - AI "First Findings" (https://playtestcloud.com/ai-powered-analysis).
- **Steam Playtest:** invites only. Collecting feedback is the developer's job, and there are no built-in analytics. https://partner.steamgames.com/doc/features/playtest
- **Antidote:** the search found SEKG vendor pages, describing real-time surveys and recordings (https://sekg.net/). The antidote.gg dashboard is **UNVERIFIED**.

### A.2 Telemetry and analytics tools

- **GameAnalytics:** a progression dashboard with success/fail per level and drop-off points, and funnels for FTUE. https://docs.gameanalytics.com/products-and-features/analytics-iq/dashboards/overview. Heatmaps: **UNVERIFIED**.
- **Unity Analytics:** funnels filtered by version and platform, an event browser with failing payloads, and a SQL explorer. https://docs.unity.com/en-us/analytics/funnels/funnels. Current heatmaps: **UNVERIFIED** (2017 docs only).
- **Unreal Insights:** one track per thread, zoom and range select, track filters. https://dev.epicgames.com/documentation/unreal-engine/using-the-timing-panel-in-unreal-insights-for-unreal-engine
- **Unreal Visual Logger,** the closest analogue to the run page: a time bar scrubs the recording, and the per-actor state text and world debug shapes follow it, filtered by category. https://dev.epicgames.com/documentation/en-us/unreal-engine/visual-logger-in-unreal-engine
- **Open-source, self-hosted game analytics:** none found that is game-specific. OpenPanel and OpenReplay are for the web.

### A.3 Agent and AI playtesting

- **nunu.ai:** plain-English test cases, tasks marked completed or incomplete with `[likely_bug]`, and "dashboards with detailed reports" (https://nunu.ai). Video, bug lists and cost: **UNVERIFIED**.
- **modl.ai:** records events, bot actions, positions and state variables (https://docs.modl.ai/documentation/html/unity_getstarted.html, snippet only). Heatmaps and video: **UNVERIFIED**.
- **A generic bot-testing article** (it names no vendor): an explored-area heatmap, a collider-issue map, logs with position, and video per test. https://www.gamedeveloper.com/programming/testing-games-with-ai-bots
- **Regression Games:** "Smart Playback" runs validations on replay (https://github.com/Regression-Games/RGUnityBots). Whether it is deterministic isn't stated, and no report is described.
- **TITAN** (arXiv 2509.22170), https://arxiv.org/html/2509.22170:
  - a stuck diagnosis in four parts: goal, attempts, why stuck, evidence;
  - crash reports with the state and action trace;
  - state-graph coverage %;
  - bugs by category;
  - a 30% false-alarm rate;
  - no dashboard figure.
- **GBQA** (arXiv 2604.02648): the agent forms a hypothesis, verifies it, and gates on confidence before reporting. Verification is by an LLM critic, not replay. https://arxiv.org/html/2604.02648
- **lmgame-Bench/GamingAgent** (https://github.com/lmgame-org/GamingAgent):
  - a leaderboard (an HF Space), replay videos made from logs at 2 fps, and per-run screenshot folders;
  - it ends a run after 100 steps with no state change (`max_unchanged_steps_for_termination: 100`);
  - no dashboard, replay or fork (primary-source read by the parent session).
- **EA SEED curiosity agents:** coverage over time vs a random policy, visited-position point clouds, region graphs, termination outliers. https://ar5iv.labs.arxiv.org/html/2103.13798

### A.4 Viewers we could reuse

| tool | local story | fit | verdict |
|---|---|---|---|
| **Rerun** | the Rust SDK writes `.rrd` offline (https://docs.rs/rerun/0.32.2/rerun/struct.RecordingStreamBuilder.html); a separate viewer binary, or npm embed (https://rerun.io/docs/howto/embed-rerun-viewer); dual Apache-2.0/MIT (https://github.com/rerun-io/rerun) | multi-timeline scrubbing with images and TextLog; a local catalog plus SQL across recordings, driven from Python (https://rerun.io/docs/howto/get-data-out, https://rerun.io/docs/reference/dataframes); no arm or study UI; API churn; opt-out PostHog analytics (https://docs.rs/crate/re_analytics/0.28.0/source/README.md) | optional `export-rerun`, Phase 3+ |
| **Inspect AI log viewer** | `inspect view` on 127.0.0.1:7575, MIT (https://github.com/UKGovernmentBEIS/inspect_ai, https://inspect.aisi.org.uk/log-viewer.html) | transcript, scoring, metadata, filters; needs Python at runtime; the unit is a sample of messages, not ticks; building an `EvalLog` from scratch isn't documented (https://inspect.aisi.org.uk/eval-logs.html) | possible `export-inspect` for the public write-up's readers; not the UI |
| **Perfetto UI** | static `perfetto-ui.zip`; traces stay in the browser (https://perfetto.dev/docs/visualization/embedding-the-ui) | `export-perfetto` already exists (`perfetto.rs`); no frame or text panel | copy-command only |
| **DuckDB local UI** | `duckdb -ui` loads its UI files from `https://ui.duckdb.org` by default (https://duckdb.org/docs/2.0/core_extensions/ui.html) | could show the runs and ledger tables with zero code; no frames or scrubber | skip (remote assets). The DuckDB CLI over `read_json_auto(...)` is a fine ad-hoc tool if already installed |
| **Arize Phoenix** | pip or Docker; Elastic 2.0 (https://www.arize.com/docs/phoenix/self-hosting/license); its telemetry docs contradict each other (https://arize.com/docs/phoenix/self-hosting/security/privacy) | LLM spans only | skip |
| **Langfuse** | Postgres, ClickHouse, Redis, S3, two containers (https://langfuse.com/resources/engineering/self-hosted-langfuse-production-checklist) | too heavy | skip |
| **Foxglove** | the open-source Studio was discontinued at 2.0, and the app asks for sign-in (https://discourse.openrobotics.org/t/foxglove-2-0-integrated-ui-new-pricing-and-open-source-changes/36583, single source) | not local-first | skip |
| Datasette, Streamlit, Marimo, Evidence, Observable | Python or Node runtimes (Observable ISC, https://www.jsdelivr.com/package/npm/@observablehq/framework) | no frame scrubber | skip (details **UNVERIFIED**) |
| Text-trajectory viewers: SeaView, AgentStepper | SeaView isn't public yet (https://arxiv.org/html/2504.08696v2); AgentStepper is academic (https://arxiv.org/html/2602.06593v1) | LLM-message-centric, with no tick or frame axis | skip. Harbor/terminal-bench, BALROG, OSWorld, Weave and MLflow viewers: unchecked |

**Game replay viewers as patterns:** each is a single page over JSON logs with a tick stepper.
- EmptyEpsilon (https://github.com/oznogon/ee-gsl-viewer);
- Ananke replay and diff (https://its-not-rocket-science.github.io/ananke/replay/);
- Flox, with input and trace on one timeline (https://flox-foundation.github.io/flox/how-to/replay-viewer/).

TAStudio and libTAS: **UNVERIFIED**.

### A.5 What is standard, and what we copy

| standard element | source | our version | phase |
|---|---|---|---|
| scrubber with state text that follows it | Visual Logger | run page (§2.3) | 1 |
| methods and sample shown with results | PlaytestCloud | build, core sha, models, n, INVALID on every page | 1 |
| tags and filters across sessions | PlaytestCloud | game page filters | 1 |
| one-page summary, finding → evidence → action, intended vs actual | Bromley, PlaytestCloud | report sections (§3.4) | 3 |
| severity from core / hard / persistent | Bromley | three raw columns plus a human baseline until calibrated | 3 |
| progression funnel | GameAnalytics, Unity | agent pass rate per place | 3 |
| stuck diagnosis | TITAN, lmgame-Bench | "agent stalled", then "softlock" after an escape probe | 3 |
| death heatmap on the level map | Halo 3, Valve | T2 only, never without a map | 3 |
| verify-fixed loop | RITE | issue re-check on HEAD | 4 |

**Not copied:**
- questionnaires;
- LLM "First Findings" as headline facts;
- video as the primary medium (tick-indexed frames are exact and cheaper).

## Note labeling page (`playtrace view --label`)

`playtrace view --label STUDY_DIR [--sample N] [--seed S] [--out DIR] [--no-open]` writes a static page for the owner's hand-labels
(sdlpop memory prereg §8). Notes are the current entries of the notebooks the ledger's reader rows name (read from `STUDY_DIR/notebooks/<basename>`),
in a seeded shuffle, blind to arm: the page names no arm, chain, notebook file or evidence run, only level, room and evidence tick.
`--sample N` draws N stratified by arm (even split, remainder to the first arms in sorted order). Each note shows the same evidence excerpt
`scripts/legacy/note_judge.py` gives the judge. Choices autosave in the browser (localStorage, keyed by study and sample hash);
"Save labels" downloads `labels.jsonl`:

    {"type":"meta","format":1,"study":"...","seed":1,"sample_sha256":"...","note_ids":["..."],"saved_at":"..."}
    {"type":"label","note_id":"...","kind":"level-route"|null,"correctness":"true"|"false"|"unverifiable"|null,"comment":"..."}

`sample_sha256` is the sha256 of the sorted note ids joined by newline. Kind null is "unsure / skip" (or not chosen); the judge ignores it.
`note_judge.py --ingest ... --key key.json --calibrate labels.jsonl` joins the labels to the batch through `key[id]["note"] == note_id`.
