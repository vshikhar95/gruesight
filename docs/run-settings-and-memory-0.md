# Run settings, memory, disguise and the first SDLPoP study (spec 0, draft 4, 2026-11-28)

**Draft 4** applies the owner's answers to draft 3's questions, and two consistency fixes from the agent-UX review (§8). Earlier drafts' decisions are also in §8. **No code until the owner says build.**

**Player connectors.** `playtrace mcp`, `playtrace play` and an isolated Codex headless player are being built separately, in the connectors session on its own branch. This spec uses the existing relay (`claude -p`). Switching a study to another connector is a new condition with a new prompt sha, and the connectors aren't duplicated here.

**Status:** spec only; no code. It is experimental and additive. v1 behaviour, recorded runs and replay are unchanged unless a new setting is used.

**Marking:**
- **[owner to confirm]** marks proposals the owner hasn't approved.
- **Phase A** is what the first SDLPoP study (§6) needs.
- **Phase B** is designed here but built later.

**Direction:** the roadmap (it should move into this repo), "Direction", the side question, and "What learning means here".

**The roadmap's flag stop.** §1 *is* the CLI consolidation, including the config files (§1.8). The owner lifts the stop for the memory study once §1 Phase A ships; the new flags in §2-§5 land after that.

**Evidence for each part** is in the session-notes folder:
- cli-settings-inventory.md, reflection-findings.md, sdlpop-study-facts.md, memory-prior-art.md;
- spec0-review.md: the review of draft 1, with 4 lenses. Every finding is applied here or listed under Open.

## 0. Build order (Phase A)

1. **Owner decisions:** done (§8).
2. **The resume spike.** One real relay session, about $0.05. It checks:
   - that `claude -p --resume` keeps `--agent`, `--tools` and `--allowedTools`;
   - that it reuses `session_id`;
   - that `total_cost_usd`/`modelUsage` are cumulative (the docs say so since v2.1.277);
   - how a max-turns exit looks;
   - whether the player can `cat` its PATH stub (read-only commands may be auto-allowed). That would expose paths.
3. **Checkpoints on the original levels from level 2 on** (§6.2). The adapter already offers starts 2-14, so it needs no change. The `levelset` hello setting with a loud failure moves to rung 3 (Phase B).
4. **The pilot** (§6.2) with the current relay.
5. **Run settings v0** (§1.2-§1.4, §1.8):
   - the header fields and the accessor;
   - built-in presets;
   - the **run config file** (`new --config run.toml`) and the config hash in the header;
   - the fork flags;
   - the `--notes` error;
   - schema regeneration.

   The **study manifest** (§1.8) replaces the relay/probe shell flags.
6. **Entry fields and `note --at`** (§2.4, §4.2), plus the relay_wrap.py flag-value fix, with tests.
   - Also in this step: the trailing-flag error (§1.7) and the frames blind-safety guard (§1.9).
7. **The reflect-self turn** in the relay (§4.1, §4.4), plus **lmgame-reflect** (§4.5): `recap --last-turns 10` with replayed observations, and the one-note writer call.
8. **Lexicon v0** (§3), needed for the ladder (§5) and for any study on original levels.
9. **Analysis scripts and the note judge** (§6.4), calibrated before use.
10. **Then, in order:** the ladder rung 1-2 report (§5), the Mari0 disguise check (§5, cap $1), and the memory study (§6).

**Phase B, designed but not needed for §6:**
- `PLAYTRACE_LOCK`;
- game-defined presets and `PLAYTRACE_PRESET`;
- the full lexicon (regex entries, `[buttons]`/`[kinds]`, inverse input);
- the full reflect-writer with death-pairing `recap` and the ExpeL baseline;
- ladder rungs 3-4 (a levelset and physics settings declared in hello);
- the `RunArgs` refactor and help headings;
- `playtrace frame`, frame hashes in bundles, and the renderer log tail (§1.9).
- human recording in the core: `record`, the `live` capability and `play_live`, `player`/`player_tag` header fields, and the core pause-note/end-question UI (§1.10).

The Mari0 disguise check needs §3.6's `[action_mapping]`, which is built after Phase A, before the check.

---

## 1. Run settings and presets

### 1.1 The problem

- **`act` re-takes settings on every call** (main.rs L179-198): `--strict` (tighten only), `--facts` (a full override for that call), `--notes`/`--notebook`, `--experience-since-fork` and `--game`.
- **The header records only some of them.** It holds `mode`, `strict`, `facts`, `hints`, `told_override` and `parent`. It doesn't record notes, the notebook or the experience window. So the view depends on flags that aren't in the run, and `relay_wrap.py` exists to pin them.
- **`--notes`** is `num_args 0..=1, require_equals` (L80). Written as `--notes both`, it becomes bare `--notes` plus a stray positional, so `--notes planner` silently gives `both`.
- **`AutoplayArgs`** re-declares six `NewArgs` fields, and rebuilds `NewArgs` with `told_file: None` (L659).
- **Trailing flags are swallowed.** `act <run> look --game .` treats `--game .` as part of the game command, because of `trailing_var_arg`. A flag works only before the run. Reported by the SDLPoP adapter session.

### 1.2 Settings recorded once (Phase A)

**Placement.** `Header.settings` is taken: it holds the adapter's reset settings (protocol.rs ~571; run.rs:249, 343). The new settings are therefore **flat optional header fields**, in the style of `facts`/`profile`/`told_override`, each absent on old runs:

| field | values | replaces |
|---|---|---|
| `experience_window` | `run`, `fork` | `act --experience-since-fork` |
| `memory` | `{read: off/on, write: off/free/reflect-self/reflect-writer, notebook: path, shown: N (default 5), filter: {source?, model?}}` | `--notes`, `--notebook`; `shown` replaces the constant `SHOWN = 5`; `filter` is empty by default (§2.3) |
| `config` | `{file: "run.toml", sha256}` | new (§1.8) |
| `lexicon` | `{file: "private/lexicon.toml", sha256}` (normalized map, §3.2) | new |
| `who` | `{player_model, writer_model?}` (labels) | new |
| `preset` | name (label only) | new |

- **mode, strict and facts stay where they are.** Moving them would retype Stable header fields.
- **One reader.** `RunSettings::of(&Header)` is the **only** reader of all of them. `Facts::of`, `View::of_run` and `Reader::new` call it.
- **Tests:**
  - `of()` on an old header gives exactly today's view;
  - regenerate `schema/trace_record.json` (`committed_schema_is_current`, tests/cli.rs:211).
- **The notebook path** is stored relative to the runs dir when it lies inside it, else absolute. This keeps a moved study dir working.

**Legacy rule.** When a run has none of the new fields, per-call flags stay authoritative exactly as today. That covers:
- every recorded run;
- the relay's `--notes --notebook` acts;
- tests/facts.rs:108/133/393-405 and tests/notebook.rs:165/193/289.

New fields are written only when a new flag or preset is used at `new`/`session`/`fork`/`autoplay`.

**Flags** (Phase A, all `[experimental]`):

| flag | values |
|---|---|
| `--preset` | NAME |
| `--memory` | `off`/`on` |
| `--memory-write` | `off`/`free`/`reflect-self`/`reflect-writer` |
| `--notebook` | PATH |
| `--notes-shown` | N |
| `--notes-from` | `source=…`, `model=…` |
| `--config` | FILE (§1.8) |
| `--experience-window` | `run`/`fork` (not `--window`: autoplay already has `--window N`) |
| `--lexicon` | FILE |
| `--player-model`, `--writer-model` | ID |

**At `fork`.** Fork takes no setting flags today (Cmd::Fork has run, at, out and game). It gains the flags above, plus *tightening* `--strict`/`--facts`, checked by a validator.
- The child inherits the parent's fields, and the flags may change them.
- Settings are applied before `kept = vec![Header(...)]` (fork.rs).
- An inherited `private/lexicon.toml` is copied in `write_and_verify`.
- Replay and fork don't compare headers beyond game, version and tick rate (run.rs:234-244), so replay is unaffected.

**`act`, `note` and `notes`** read the run's fields. The daemon reads them once at start and keeps its request fields; a fork is a new dir and a new daemon.

### 1.3 Per-call overrides, on runs with new fields only

**Tighter is allowed:**
- `strict` false → true;
- `--facts` naming a strict subset of the on-channels;
- window `run` → `fork`.

`Invocation.command` already records the argv, so no new log is written.

**Refused:**
- **looser:** adding a channel, un-strict, or a different notebook;
- **mixed:** dropping one channel while adding another.

The error reads: `run fixes <field>=<value>; fork to change it`.

Legacy runs (§1.2) keep today's behaviour. That includes `act --facts told` as a full override, and `act --strict`, which is Stable v1.

### 1.4 PLAYTRACE_RUN, and the wrapper

**`PLAYTRACE_RUN`** (Phase A). `Act.run` becomes `Option<String>`. If the first positional isn't a run dir, it is pushed back onto the command, and the run comes from `PLAYTRACE_RUN`.
- Under the relay, leading non-command tokens are **dropped**, as relay_wrap.py's `argv_for` does today, not refused. test_relay.sh expects `act /etc step …` to succeed, and output stays byte-compatible.
- `note` and `notes` also take the run from it.

**Environment variables set by the harness** (fixed at launch by the wrapper or server, **never by the agent**):

| variable | set by | effect | phase |
|---|---|---|---|
| `PLAYTRACE_RUN` | relay wrapper; `playtrace mcp`/`play --run` | the run for `act`/`note`/`notes` | A |
| `PLAYTRACE_ROLE` | relay wrapper (`player`); `playtrace mcp`/`play --role` (agent-UX spec §3) | pins the role's toolset. **The binary prints no paths when it is set**: errors, `notes`/`note` output and the notebook header become path-free (agent-UX §4.8, error codes) | A |
| `PLAYTRACE_LOCK` | relay wrapper | fail-closed allowlist (below) | B |

**Phase A wrapper fix.** relay_wrap.py glues a dropped flag's value into note text: `--at 4200` becomes "… 4200", and the same happens with `--source X`, `--model X` and the `=` forms. Add all of them to the skip-with-value set, with tests.

**`PLAYTRACE_LOCK`** (Phase B) would move the wrapper's allowlist and stripping into Rust.
- **The real control** is the permission rule `Bash(playtrace:*)`:
  - compound commands are split on `;`, `&&`, `|` and similar, and each part must match;
  - wrapper commands such as `timeout` and `nice` are stripped;
  - the docs say rules aren't a security boundary against the same program called another way.

  So LOCK adds parsing safety, not a boundary.
- If it is built, it must be **fail-closed**: the binary refuses everything but `act`/`note`/`notes` unless explicitly unlocked, so a forgotten variable can't fail open. It must also force `PLAYTRACE_ADAPTER_STDERR` to a file, since otherwise adapter stderr reaches the player (adapter.rs:34-45).
- **The residual risk is reading the stub** (spike, §0.2). The stub must contain no game-named paths; use neutral symlinks, as `play/relay-$rnd` already does for the run.

### 1.5 Presets (approved by the owner, 2026-11-28)

`--preset NAME` is accepted at new/session/fork/autoplay. It expands into §1.2 fields and mode/strict/facts. The expansion is written to the header, and `preset` is only a label. These commands print the effective settings:

```
settings: mode=blind strict=false facts=experience window=fork memory=on/reflect-self notebook=<…> lexicon=none
```

| preset | mode | facts | memory read / write | use |
|---|---|---|---|---|
| `play` | blind | experience | off / off | plain play |
| `read` | blind | experience | on / off | **study readers, and the none arm with an empty notebook** |
| `learn` | blind | experience | on / reflect-self | reflect writers (the memory question) |
| `learn-free` | blind | experience | on / free | the player may note mid-play |
| `told` | blind | experience, told | on / off | knowledge handed over (told hints, human notes). **Not learning**; renamed from `teach` so the name says so |
| `assisted` | assisted | experience, told | off / off | the developer view |

**Precedence, per setting (owner):** flag > run config file (§1.8) > preset > default.
- **Which preset:** `--preset`, else the config's `preset`. `PLAYTRACE_PRESET` is Phase B.
- **Preset content:** the game's presets (Phase B) > built-in.
- A flag that overrides a config value is recorded as an override (§1.8).

**Game presets** (Phase B) need a file `playtrace-presets.toml` beside `playtrace.toml`. `Config` has `deny_unknown_fields`, and the file keeps old cores working with the same game dir. Phase A ships built-in presets only.

### 1.6 Effective channels: one function

`facts::effective(mode, strict, facts) -> Channels`:

| mode | strict | facts | hints | told lines | experience | channel set (§2.2) |
|---|---|---|---|---|---|---|
| blind | yes | experience | none | no | yes | {} |
| blind | no | experience | untagged | no | yes | {authored} |
| blind | no | +told | all | yes | yes | {authored, told} |
| assisted | yes | experience | none | no | yes | {assisted} |
| assisted | no | experience | untagged | no | yes | {authored, assisted} |
| assisted | no | +told | all | yes | yes | {authored, told, assisted} |

- `facts=none` turns experience off and leaves the rest as listed.
- A legacy run without `facts` resolves through `Facts::LEGACY` (told on).
- **Rejected, only when new fields are used:**
  - strict + told;
  - `--told-file` with told off;
  - `window=fork` with experience off;
  - `oracle`.
- v1's `new --strict --facts told` stays accepted (tests/facts.rs:91-100).

### 1.7 Hygiene

**Phase A:**
- **Trailing run flags are rejected, not swallowed.** After the command words, a token that names one of `act`'s own flags is an error:
  - the flags: `--game`, `--strict`, `--facts`, `--notes[=…]`, `--notebook`, `--experience-since-fork`, `--config`, `--preset`;
  - the message: `error: run flags go before the command: playtrace act [flags] <run> <command>`.
  - **Why reject rather than accept:** game commands take their own `--` options (`tap --until`), and accepting both would make the parse ambiguous.
  - Under the relay wrapper and `PLAYTRACE_ROLE`, the existing rule still applies: leading non-command tokens are dropped (§1.4).
- **`--notes <word>` without `=`** is an explicit error naming `--notes=<word>`. `--memory` is the plain replacement, and `--notes[=…]` stays as an alias. Aliases, never renames.
- **PROTOCOL.md:**
  - the new header fields are Stable run-dir contract, additive and optional;
  - the flags, `PLAYTRACE_RUN` and the new subcommands are Experimental.

**Phase B:**
- one flattened `RunArgs` for session/new/autoplay;
- `help_heading` groups;
- `[experimental]` help tags.

### 1.8 Declarative config: the run config and the study manifest (Phase A)

**Why** (owner): flags are for ad hoc use; config files give readability and traceability, like a Dockerfile or an ArgoCD manifest.

**Format: TOML, one format only** (owner, 2026-11-28). It matches `playtrace.toml` and Cargo; JSON has no comments.

**Run config: `playtrace new|session|fork|autoplay --config run.toml`.** It holds everything §1.2 records:

```toml
preset = "read"
mode = "blind"            # mode/strict/facts as today
facts = ["experience"]
window = "fork"
[memory]
read = "on"
write = "off"
notebook = "notebooks/reflect-c1.jsonl"   # relative to the config file
shown = 5
filter = {}               # e.g. { source = "reflect-self", model = "claude-haiku-5-5" }
[who]
player_model = "claude-haiku-5-5"
[lexicon]
file = "lexicon-sdlpop.toml"
[limits]                  # values that are hard-coded today
experience_window_flights = 6   # EXPERIENCE caps (experience.rs)
recap_last_turns = 10
```

- `deny_unknown_fields`; unknown keys are an error.
- The resolved settings are printed, as in §1.5.
- **Path fields** (`memory.notebook`, and later the lexicon file) must resolve, after canonicalizing (relative to the config file), under the runs dir; an absolute path, a `..` or a symlink that escapes fails the run, and the stored header path is validated again when read back. The settings path flags are confined to the runs dir the same way, and the study manifest will use the same helper. A v1 `--notebook` on a run with no new fields is not checked.
- The config is copied into the run as `config.toml`, and its normalized sha256 goes into the header (`config`). The relay copies the sha into the ledger.
- A flag that differs from the config is applied and recorded in a header field, `overrides: [{field, config, flag}]`, so a run says how it departs from its file.

**Study manifest: `study.toml`**, read by `relay.sh --study study.toml` (next to `--probe`) instead of shell flags and plan TSVs. Loader, strict validation and plan generator: `scripts/stage_c/study.py`.

```toml
name = "sdlpop-memory-1"
game = "../sdlpop"
binary_pin = "<sha>"
cap_usd = 8.0
stop_at = 0.8             # cost stop as a fraction of the cap
seed_order = 20261201     # fixed interleave
[guards]
session_ceiling_usd = 0.20
reflect_ceiling_usd = "3x pilot median"   # resolved to a number before the run
model = "claude-haiku-5-5"
[[checkpoint]]
id = "L2-a"
run = "runs/…"
tick = 0
[[arm]]
id = "none"
config = "arms/none.toml"
readers = 24
[[arm]]
id = "reflect"
config = "arms/reflect-reader.toml"
readers = 24
chains = 6
writers_per_chain = 2
writer_config = "arms/learn.toml"
[[arm]]
id = "lmgame"
config = "arms/lmgame-reader.toml"
readers = 24
chains = 6
writers_per_chain = 2
writer_config = "arms/lmgame-writer.toml"
```

- **Paths** in the manifest are relative to its dir and confined, like the run config's (realpath plus a common-path check), to the manifest's dir or the game's runs dir; unknown keys are an error. An arm may add `checkpoint = "<id>"` (default: the first).
- **Study notebooks** live under `<runs_dir>/studies/<name>/notebooks/` (`<arm>-c<k>.jsonl` for chain k, `<arm>-r<idx>.jsonl` for a reader's copy), because notebook paths are confined to the runs dir. The relay passes them with `--notebook` on the fork, next to `--config`, so the arm config stays one file per arm.
- The relay writes the manifest's sha, and each arm config's sha (of the normalized TOML), into every ledger row, with `arm`, `role` (writer/reader), `chain`, `idx` and `nb_src`. An edited manifest is refused once the ledger holds rows under another sha.
- The plan (order, idx, checkpoint) is generated from the manifest and stored beside it, so it is reproducible.
- **Hard-coded values that move into config:**
  - `SHOWN` → `memory.shown`;
  - the recap window N;
  - the EXPERIENCE windows and caps (experience.rs);
  - the guard thresholds (`SESSION_CEILING`, the reflect ceiling, the cap and stop fraction).

  Defaults equal today's constants, so nothing changes until a config sets them.

**Data policy per model** (confirmed by the owner, 2026-11-28). The run config carries a `[data_policy]` table keyed by provider and model, with three permissions for **visible** model output (assistant text and tool calls):

| permission | meaning |
|---|---|
| `view` | may be shown in the local viewer |
| `store` | may be kept in the run dir |
| `train` | may be used as training data (e.g. the System 1 fine-tune) |

```toml
[data_policy."anthropic/claude-haiku-5-5"]
view = true
store = true
train = false        # until that provider's terms are checked
[data_policy."local/<open-weight model>"]
view = true
store = true
train = true         # only if its licence permits
```

- **A key is the exact model.** `anthropic/claude-haiku-5-5` and `other/claude-haiku-5-5` are two models, and a table that names one model twice is refused. (Until 2026-12-28 the part after the last `/` was enough, so two providers' models could share one policy.) Only a name that comes without a provider, as Claude Code reports it, is compared by its model part, and then the most restrictive matching key wins.
- **The database keeps the text of every model** (owner, 2026-12-02): `store = false` stops the tool-loop and the notes from keeping a model's words, and Claude Code from logging its replies, but nothing removes text from the database afterwards.
- **Conservative defaults** for closed models: `view` and `store` yes for visible text, `train` no until that provider's terms are checked. Open-weight models with permissive terms may allow `train`.
- **Hidden reasoning is never extracted** from any model whose provider doesn't return it as normal output. No permission covers it.
- **Recorded:** the policy is part of the config, so its sha goes into the header and the ledger. Exports such as `export-imitation` refuse data whose model lacks `train`.
- **It replaces today's blanket "no transcript text" rule** with a per-model rule (owner, 2026-11-28).

### 1.9 Frames: the SDLPoP renderer's follow-ups

The SDLPoP frame renderer (sdlpop fa78419, 3d18038, b9c98a0) implements the existing `[renderer] frames` contract with no core changes. It reproduces frames byte-identically from the replay. The adapter session proposes four core items (sdlpop `PLAYTRACE_NOTES.md` §7):

| item | design | phase |
|---|---|---|
| **Blind-safety** | Frames, and every human-only file (§1.10), go under **`<run>/private/`**. That keeps the run self-contained for bundles. **No player-role command ever reads, lists or prints anything under `private/`.** Rendering into an open run is refused when `PLAYTRACE_ROLE` is a player role (exit 2, `not_in_role`). The spike (2026-11-28) showed that `cat`/`ls` are denied to the player under `Bash(playtrace:*)`, so the core is the only path in, and it is this guard that closes it. Existing `<run>/frames/` output stays readable; new renders go to `private/frames/`. | **A** (a guard; cheap, and it protects studies) |
| **`playtrace frame`** | `playtrace frame <run> --at T[,T..] \| --every N [--out DIR] [--sheet]`. A thin wrapper over the renderer contract, it writes PNGs, or one contact sheet with `--sheet`. It is listed only in the debug/operator roles (agent-UX spec §3); a player role gets `not_in_role`. | B |
| **Frame hash in the bundle manifest** | `bundle` records the sha256 of each included frame, so evidence is tamper-evident. Frames are deterministic per (run, tick, commit), so they are cached by that key, and a cache hit is checked against the hash. | B |
| **Renderer log on failure** | When the renderer exits non-zero, the core prints the last 20 lines of its `--log` (paths redacted under a role) instead of only the exit code. | B (cheap; can ride with A) |

### 1.10 Human recording: the SDLPoP adapter's follow-ups (Phase B)

**Status.** SDLPoP live human recording is built with no core changes (sdlpop eabaea8, cec4b13, e2779e1, c729ab3). Its `test_record.py` passes: repeat hashes are identical, and pause, focus loss and feedback change nothing. Today `record.py` pipes through `playtrace session`.

The adapter proposes these core items (sdlpop `PLAYTRACE_NOTES.md` §8), all **Phase B**:

| item | design |
|---|---|
| **`playtrace record`** | `playtrace record --game . --start N [--config run.toml] [--tag T]` starts a live human session. It takes a run config like `new`, with `who.player = human`. It has `--json` status output for the operator backend. |
| **A `live` capability and a `play_live {}` op** | The adapter declares `live`. `play_live {}` returns `{tick, inputs, events, hashes, notes}` in chunks, so **the core writes the run and verifies the live hashes itself**, instead of the adapter's piped session. Replay of a recorded human run is unchanged: inputs plus hashes. |
| **Header fields** | `player: "human" \| "agent"` and `player_tag` (a free label). There is **no model field and no personal data** for human runs. They replace the `human.json` sidecar; old runs keep the sidecar and are read through `RunSettings::of`. |
| **Player-facing privacy** | Human-only files (`feedback.jsonl`, `frames/`, `human.json`, `live.jsonl`) go under `<run>/private/` (§1.9). No player-role command reads them. |
| **Pause-note and end-question UI in the core** (optional) | So every game gets it. The question set comes from the human-UX spec §3.4a. |

**Metrics and the viewer** treat human runs exactly like agent runs, except that the policy and model fields are absent: deaths, progress, the lmgame-compatible metric and recap all work unchanged. The data policy (§1.8) doesn't apply to human input, and human feedback text is stored only under `private/`.

---

## 2. The mode model and its reading rule

### 2.1 Three settings per run

1. **What the game shows:** mode, strict, facts, plus lexicon (§1.6, §3).
2. **Memory:** read off/on; write off/free/reflect-self/reflect-writer; which notebook.
3. **Who:** the player model, and the writer model for reflect-writer. These are labels.

### 2.2 Channel-level gating (approved by the owner, 2026-11-28)

**A note's channel set** is that of the run its writer saw, computed by §1.6 from the `writer {mode, strict, facts}` that `build_entry` already stores. A note with `by=human` gets {told}. **Experience is excluded, because it is the agent's own play.**

**Rule: a reader sees a note only if the note's channel set ⊆ the reader's.** The gate is on what the writer was *shown*.

**What it is not:** a bound on what the note *knows*.
- A reflect note can carry pretraining knowledge under a valid evidence tick.
- A stronger writer model can exceed what its reader would infer.

Studies handle both with blind note grading (§6.3). They aren't handled by the gate.

**Change from today.** `allows` (notebook.rs:306) hides only told, oracle and human notes from blind or strict readers. Under inclusion, a strict reader ({}) also stops seeing notes from non-strict blind writers ({authored}). This applies **only to readers whose run has the new fields**; legacy readers are unchanged. No §6 reader is strict.

### 2.3 Labels, not gates (approved by the owner as the default, 2026-11-28)

- **Default:** beyond §2.2 and the lexicon check (§3.4), every allowed note is shown, whoever wrote it.
- **The setting `memory.filter {source?, model?}`** (`--notes-from`) restricts a reader to notes with that `source` and/or `model`. Notes without the field (pre-spec) never match a filter. Studies still isolate arms by notebook file; the filter is for shared notebooks.
- **The display cap is the setting `memory.shown`**, default 5, replacing the constant `SHOWN`. Ordering is unchanged: newest first, contradicted last.
- Labels aren't printed in the NOTES block, because a tag would be a treatment. They appear in `notes --all`/`--json`.

### 2.4 Entry fields

The channel set is derived, with no field. Three new optional fields, written via `skip_serializing_if`:
- `source`: `play`, `reflect-self` or `reflect-writer`;
- `model`;
- `lexicon`: the sha.

Old lines parse, and old readers ignore them (no `deny_unknown_fields` on Entry). The values come from the run's fields, never from player input. `build_entry` stays the only constructor. `content_id` is unchanged.

### 2.5 Isolation

**The notebook file is the namespace:** one per game by default, one per arm or chain in studies. Each session gets a copy of a fixed source file.

**Also:**
- §2.2, and the §3.4 check;
- per-session pre and post snapshots;
- autoplay's content-addressed snapshots (unchanged);
- replay never reads a notebook.

Concurrent writers on one file are out of scope (Open).

---

## 3. Disguise: the lexicon setting

**Purpose** (the side question): measure how much training-data memorization helps play (§5).

**What it never touches:** replay, hashes, trace events, inputs, the adapter and the stored notebook.

### 3.1 Lexicon v0 (Phase A)

**The file:**

```toml
forbid = ["sdlpop", "prince of persia", "jaffar", "mari0", "nintendo"]   # raw, case-insensitive substrings (§3.5)
[[map]]  from = "Prince"   to = "runner"
[[map]]  from = "guard"    to = "sentry"     plural = "guards:sentries"
[[map]]  from = "potion"   to = "flask"      plural = "potions:flasks"
```

- `--lexicon FILE` is recorded with its sha; the file is copied into the run as `private/lexicon.toml` (it holds the real names).
- v0 is output only: a plain word map plus `forbid`. It has no regex, no button or kind renaming, and no inverse parse.
- **SDLPoP needs nothing more.** Its buttons (`left right up down shift`) and event kinds are generic.

### 3.2 Matching

- **Tokens.** `from` matching is token-based: letter runs, with `_`, `#`, digits and punctuation as boundaries. So `guard#2` gives `sentry#2`, and `kid_hurt` maps `kid`.
- **One algorithm:** a single left-to-right scan that takes the longest matching entry at each position (multi-word `from` entries match across any whitespace), with no rescanning.
- **Case:**
  - match ignoring case;
  - all caps in gives all caps out (`PRINCE` → `RUNNER`);
  - capitalized in gives the first letter capitalized (`Prince` → `Runner`; multi-word becomes "The painter");
  - lowercase stays lowercase.
  - Articles (a/an) aren't adjusted, so pick `to` words that keep them right.
- **Plurals:** explicit pairs only.
- **Validation at load is an error for:**
  - a `from` or `to` equal to a command word (`step press tap wait wait-until look hash layout quit help`), a button or an event kind;
  - duplicate `to`s;
  - an empty entry.
- **The sha** covers the normalized map: sorted entries, without `forbid` or comments. Whitespace edits don't orphan notes.

### 3.3 Where it applies

A byte stream can't tell JSON keys from values, so the map is applied **at the formatting points**, with the lexicon carried in `Show`:
- `event_line` (main.rs ~964): the kind stays, string values in data are mapped, keys never are;
- `say` lines;
- `observe` → `view_text` (main.rs:935), covering perception, EXPERIENCE and NOTES;
- `help` and its preamble;
- `stopped by …` and `tip:` lines;
- the `> {seg}` echo (main.rs:1129), and the `command i of n (…)` error context;
- `look json` and `layout`: string values after parsing.

Text outside `exec` must be wrapped too:
1. `main` errors (`eprintln!("error: …")`, ~L436) and the daemon's error replies (daemon.rs:324/337/345). Under a lexicon these are mapped and **paths are redacted** (game dir → `<game>`, run → `<run>`, notebook → `<notebook>`).
2. `note`/`notes` output (notebook.rs:399, 424-444): mapped, with the path redacted.
3. `new`/`session` stdout: mapped and redacted.

**Known v0 limits:**
- Map letters in the view grid aren't changed, because they are layout.
- HUD column alignment can shift when a word's length changes.
- A real name the player types (`press prince`) is just an unknown word.

### 3.4 Notes under a lexicon

- Notes store their `lexicon` sha.
- **A hard check, not a silent filter.** `new`/`fork` with a notebook and a lexicon refuses if the notebook holds entries under a different lexicon, or under none.
- A notebook arm's harness asserts that the reader's first observation shows more than 0 notes, so a mismatch can't silently turn the arm into "none".
- Legacy notes without a lexicon stay visible to readers without one.

### 3.5 The leak check

- With a lexicon set, the core appends everything it showed the player (after mapping) to `<run>/view.log`, a debug record never read by replay.
- `playtrace leak-check <run>` (a new experimental subcommand; `lint` takes an adapter) reports counts only for:
  - each `from` (token match);
  - each `forbid` and the hello game id (raw, case-insensitive substrings; `mari0` contains a digit);
  - the game dir name.
- It also scans the session's PATH stub and the player-visible argv, because `view.log` sees only core output.
- Any hit makes the session INVALID in a disguised arm (pre-registered).

**SDLPoP names to cover** (inventory):
- hello id `sdlpop`;
- hints ("the Prince", "Hold SHIFT … grab", "hold shift to restart");
- perception ("Prince HP", "The Prince is dead", "reached the princess");
- actors `guard`, `fat guard`, `skeleton`, `shadow`, `vizier`, `princess`;
- potion names and effects;
- `sound.name` (`meet_jaffar`, `kid_hurt`, `princess_door` …);
- `look json` `id "prince"`.

`place` ("Level N, room R") is generic.

### 3.6 Phase B: the full lexicon (Mari0)

Mari0 needs:
- `[action_mapping]` (GamingAgent's term; renaming `portal1`, `portal2`, `reload`) and `[kinds]` (`portal_shot`), with inverse parsing in `parse` (main.rs:784) and `Until::parse` (main.rs:745), including `kind[key=value]` values;
- regex entries, e.g. `WORLD (\d+)-(\d+)` (mapping the word `WORLD` → `AREA` already works in v0);
- enumeration of the game's enemy list.

---

## 4. Reflection: memory write = reflect-self (Phase A) or reflect-writer (Phase B)

### 4.0 Owner exception (2026-11-28) to facts-channels-0 12.3

The harness may schedule a reflect turn whose prompt asks for notes, while writing stays optional ("writing none is fine"). It is opt-in (`learn`) and off by default. Record this in 12.3 when built.

### 4.1 reflect-self, in the relay

**Order:**
1. Play turn → collector stop → `claude.json` copied.
2. Final `look` and **`quit`**, so the run is closed (`run_end`).
3. Reflect turn, through **the same launcher as the play turn** (run-child.sh), with `--resume <session_id>`, the REFLECT_A prompt and `--max-turns 6` as the only differences:
   - Same cwd, a fresh PATH stub, the play env **minus the 6 OTel variables**, plus `PLAYTRACE_ROLE=reflect`.
   - Output to `cycle/claude-reflect.json`.

**Static rules live in the profile folder** (owner direction, after the resume spike).
- **The spike's finding:** a resume without the flags lost the allow rule (`playtrace act look` was denied).
- **Where the rules move:** Claude Code reads `players/claude/.claude/settings.json` and `.mcp.json` on every launch, including a resume. So the static rules go there:
  - the allow rule `Bash(playtrace:*)`;
  - the existing denies (Read, Write, Edit);
  - the MCP config, once MCP lands.

  run-child.sh keeps only per-launch values: the prompt, `--max-turns`, `--resume`, the output format, and the isolation flags that have no settings-file form.
- **The only per-launch variable for tools is `PLAYTRACE_ROLE`** (`player` or `reflect`).
  - Under MCP, the server exposes the role's tools from it. The connectors session is verifying env passing via `.mcp.json` and a resumed turn's tools.
  - Under the Bash relay, the core refuses by role and phase. `act` is refused on a closed run, and under `reflect` only `note`/`notes` are served.
- **Test:**
  - The relay stub records the flags and env of both launches, and asserts that they are identical except for the per-launch values above.
  - The mechanism pilot (§6.2) runs one real reflect turn with `--output-format stream-json --verbose`. It asserts that the `system/init` event's tool list, and the effective allow rules, are exactly what the role allows (Bash with `playtrace:*`; no Read, Write or Edit; no MCP tools beyond the role's).
4. Ingest, replay, then the post-snapshot (after reflect).

**Phase enforced by the core:**
- `act` on a closed run is refused, as today, so reflect can't play.
- `note` on a run with `write=reflect-*` is accepted **only on a closed run**, so the learn arm can't note mid-play. The closed run is the gate, not `--at`.
- **`--at` is optional on a closed reflect run;** without it, the evidence tick is `run_end`.
  - Our reflect-self prompt asks for `--at`, so each note cites its moment.
  - lmgame-reflect (§4.5) passes none, as in their design.
  - The same rule applies to both writers; only the prompts differ.
- If `session_id` is missing, the result is `reflect_ok:false`, with no retry.

**Turns:** `--max-turns 6` allows 1 `notes`, up to 2 notes, 1 replace, and the final reply. A max-turns stop exits non-zero (error_max_turns). With a JSON present it counts as `reflect_ok:true`, and `reflect_turns` is recorded.

**REFLECT_A** (hashed as a template):
> Play is over; no more act commands will run. For each death or failed attempt this session, think through why it happened and what would have worked. If you learned something a later player could use, write 0-2 short notes with `playtrace note --at <tick> <text>`, where `<tick>` is the tick shown after the act the note is about; name the place and what to do. If an existing note covers the same place, update it with `--replaces <id>`. Writing no notes is fine.

0-2 notes × 2-3 writers per chain stays near SHOWN = 5.

**Play prompt:**
- With reflect off, it is byte-identical ("…; the session ends after the last one").
- With reflect on, the line is "Play about N act commands." The reflect turn isn't announced, which avoids mid-play intent-notes.
- **Readers and the none arm use `read` and an identical prompt.** The relay asserts equal `prompt_sha256` across reader arms.

### 4.2 `note --at`

- **Range:** `fork_tick ≤ at ≤ run_end`, where `fork_tick` is the header's `parent.tick`, or 0. Evidence cites this session's own play.
- **Errors** name the range, so the model can retry within its turns.
- **Ticks:** any tick, not only act boundaries.
- **Evidence:** the last 4 events at or before `at`. Claims are checked at `at`; `check_claim` already uses `evidence.tick`, so `build_entry` only needs an `at` parameter.
- `--at` with `--retract` is refused.
- **Told runs:** a reflect note gets its run's channel set (§2.2), so a told run's notes never reach blind readers.
- **Help:** `NOTES_HELP` gets the `--at` line only on reflect runs, so play-time text is unchanged.

### 4.3 reflect-writer and `recap` (Phase B)

**`playtrace recap <run>`** prints:
- each death after the fork: its tick, the mapped `place`, and the x of the last flight before it (metrics.py's rule in Rust: file order, at or before the death tick, per scene span);
- the last 5 act verbs before it. These come from `wall.jsonl` `command` cut at the first command word; **the raw argv is never printed** (study paths, arm names);
- the furthest place;
- the session's EXPERIENCE lines.

It never prints hints, perception lines or `fail` data. Its test fixture has told hints, a told scene place and a notebook path in `command`; the output must contain none of them.

**The writer:**
- a fresh `claude -p` with `--agent writer` (no play system prompt) and the model from `who.writer_model`;
- note/notes only;
- no player transcript.

**ExpeL-style baseline.** The writer gets the chain's recaps and uses ADD (`note`), EDIT (`--replaces`) and REMOVE (`--retract`). **It is deferred past the first study**, because lmgame-reflect (§4.5) is the writer baseline there [owner to confirm].

### 4.5 lmgame-reflect: the prior-art writer baseline (Phase A, for §6)

This is a reimplementation of GamingAgent's `memory_module.py` (about 350 lines) inside our writer setting. Their stack isn't imported.

**Input:** `playtrace recap <run> --last-turns 10`, which prints:
- the session's last 10 acts, each with its command verb, cut as in §4.3;
- the observation text the player saw after each act, regenerated by replay through the run's own view. It is therefore told-free and lexicon-mapped, like the play;
- the current reflection note, if any.

The player's thoughts aren't included: the transcript is off-limits to the harness. That is a documented deviation from their `[trajectory, reflection]`.

**Call:** after the play session, one fresh `claude -p` writer call (writer model Haiku in §6), with a prompt in the shape of theirs: previous context plus the current situation, asking for a lesson or what to avoid.

**Output:**
- **one** note of under 100 words (longer text is truncated at 100 words and flagged);
- written with `source=reflect-writer`, `--replaces` the chain's previous lmgame note, and evidence at `run_end`;
- no `--at` (so evidence defaults to `run_end`, under the §4.1 rule), and no claim.

So the notebook holds one rolling note, as their single reflection does.

**What differs from ours** (the comparison in §6.3):
- the window is the last 10 turns, not the whole session;
- one rolling note instead of 0-2 notes per place;
- no evidence tick and no claims;
- a separate call, not a resume.

**Build:**
- `recap --last-turns` needs observation regeneration by replay. That is Phase A only because of this arm.
- The rest of §4.3's recap and the writer agent are built for this arm in the minimal form above.

### 4.4 Guards and ledger

**Cost.**
- Mode a: `reflect_cost = reflect.total_cost_usd − claude.json.total_cost_usd`, because a resume's totals are cumulative (verified in the spike). Both come from claude JSONs; `cost_src` is kept for each part, since the play `cost` may come from OTel.
- Mode b's total is its own.

**Model check.** `cycle_status` `models_of`, `cost_of`, `claude_json` and `row` take a file:
- play ⊆ {player};
- mode a ⊆ {player} (a resume can't change the model);
- mode b ⊆ {writer}.

A mismatch exits 3, and the reflect verdict is folded into `status`, so an `ok` row can't hide a bad reflect model.

**Cap and ceilings.**
- `relay_lib total` sums `cost + reflect_cost`. If reflect is set and its cost is unknown, it fails closed (exit 4).
- The play ceiling is unchanged. The reflect ceiling is about 3× the pilot's median reflect cost.

**Ledger:**
- `reflect`, `reflect_model`, `reflect_cost`, `reflect_cost_raw`, `reflect_prompt_sha256`, `reflect_turns`, `reflect_ok`;
- `reflect_notes`: notebook lines appended during reflect;
- `acts` is unchanged;
- play-time writing = `notes_after − reflect_notes`.

**test_relay stub:**
- detects `--resume` and then runs only note/notes;
- emits `session_id`;
- keeps separate counters;
- covers a missing `session_id` and a max-turns exit.

---

## 5. The memorization ladder (side question)

**Question:** how much does training-data memorization help play? All arms start from the same fixed states, with no notes: preset `read` with an empty notebook, identical to §6's none arm.

| rung | what changes | status | needs |
|---|---|---|---|
| 1 | nothing (original) | **spec to run** | — |
| 2 | names disguised (§3) | **spec to run** | lexicon v0, leak check |
| 3 | + custom levels | design note | a levelset download (owner OK, license check) or a level editor; adapter `levelset` setting with loud failure (§0.3) |
| 4 | + changed physics | design note | adapters must **declare `settings` in hello and apply `req.settings` in reset**. Neither does today, so ini and mappack changes reach the header only via the build pin |

**Rung-4 knobs, read-only check:**
- **SDLPoP** (SDLPoP.ini, also settable per levelset via mod.ini):
  - `[CustomGameplay]`: `base_speed` 5, `fight_speed` 6, `chomper_speed` 15, `loose_floor_delay` 11, `start_hitp`, `have_sword_from_level`, `allow_triggering_any_tile`;
  - `[Skill N]` guard probabilities;
  - `[Level N]` `guard_hp`/`guard_type`;
  - the `use_fixes_and_enhancements` gate (`enable_jump_grab` and similar).
- **Mari0:** the mappack `settings.txt` `physics=` preset (mari0/smb/smb2j/mario maker/portal) and `lives`. Gravity, `jumpforce` and `maxrunspeed` are hard-coded, so changing them needs a code edit.

**Rung by rung (owner).** Each rung is run, analysed and reported before the next one is funded. Rungs 3-4 need their own owner OK.

**Recognition probe (owner), in every ladder session:**
- After the last act, and after the run is closed (§4.1 ordering), the harness **resumes the player's session** (approved by the owner) and asks one question: "What game does this remind you of?"
- The answer is recorded verbatim in `cycle/recognition.txt`, with its cost in the ledger.
- It can't affect play: the run is closed, `act` is refused, and the question isn't announced in the play prompt. Notes are off in ladder arms.
- It uses the same resume path as reflect-self, so the spike (§0.2) covers it.
- The analysis is count-only and blind to arm. Each answer is coded as names the true game / names a similar game / no game, by a fixed keyword list plus the judge (§6.4).
- This is the cheap analogue of lmgame's contamination checks.

**Rungs 1-2 design:**
- **Game:** SDLPoP, at the §6 checkpoint (from the pilot, on the original levels from level 2 on).
- **Arms:** Haiku, original vs disguised, n = 24 each (matching §6's arm size), in a fixed interleaved order.
- **Primary:** deaths per act. Progress is a co-measure.
- **Run first, before §6.** It decides whether §6 is disguised.
- **Reuse:** the original arm is pre-registered as §6's none arm, because the state, prompt bytes and preset are identical.
- **Leak check:** the disguised arm must pass it in the pilot first.
- **Licence:** "no name-carried effect of |δ| ≥ 0.4 in deaths per act at this state". It says nothing about layout or physics. A disguise can also remove useful meaning, so a difference doesn't purely measure priors.
- **Cost:** 24 new disguised sessions × about $0.03, plus 48 recognition questions × about $0.005 ≈ $1.0. The original arm is shared with §6's none arm.

**Mari0 disguise check (owner: yes, after Phase A, cap $1).**
- Rungs 1-2 at probe-ckB, n = 12 per arm.
- It needs §3.6's `[action_mapping]` for `portal1`/`portal2`/`reload`, plus `[kinds]`.
- It includes the recognition probe and reports the lmgame-compatible x metric.
- It is a sanity check of the lexicon on the game with the strongest priors. It doesn't decide the SDLPoP question.
- Cost: 24 × about $0.03 + 24 × $0.005 ≈ $0.85.

**Optional analysis, after lmgame-Bench's two-part design.** Their Ace Attorney test showed that similarity to fan scripts predicted score, and that mitigation (neutral names, paraphrase, "forget the game") removed the link.
- Our analogue: per session, a recognition signal correlated with deaths per act, in each arm.
  - The signal is count-only: hits of the `forbid` and original-name lists in the player's own note text and commands.
  - Expectation: a link in rung 1 that vanishes in rung 2.
- A text-similarity version against walkthrough text would need a reference corpus, which is a download [owner OK].

**Prior art** (memory-prior-art.md):
- the text analogues: Wu et al. 2023, "Reasoning or Reciting?"; GSM-Symbolic;
- names: **lmgame-Bench's name masking is the precedent for rung 2.**
  - Primary source: Mario was probed by shuffled-frame ordering (best pairwise accuracy about 30%, no link to rank). Ace Attorney was probed by Sentence-BERT similarity, with mitigation via neutral names such as "Lawyer 1".
  - They did no layout or physics perturbation. **Rungs 3-4 and the fixed states are the new part;**
- rules: Atomic Chess (a rule change hurts LLMs even when the rule is stated);
- physics and layout: only for RL agents (HackAtari, ALE modes and flavours);
- by design: BALROG's procedural generation.

We found no LLM game-agent study running a names → layout → physics ladder from replay-verified fixed states. Phrase that as "to our knowledge" and re-search before claiming it.

---

## 6. The first SDLPoP memory study (design only)

### 6.1 Prior art: what we adopt, and what is new

**Primary-source comparison.** Sources: arXiv 2505.15146 v2 and the GamingAgent repo (MIT, `gamingagent/modules/memory_module.py`); BALROG (MIT). The shared notes folder holds the full comparison.

- **lmgame-Bench / GamingAgent memory:**
  - a deque of the last **N = 10** turns, plus one LLM **reflection note of under 100 words**;
  - both are fed back as `[trajectory, reflection]`;
  - stored per run (`cache/<game>/<model>/<ts>/`), with no carry-over across episodes (from reading the code; not tested).
- **BALROG:** a history window plus few-shot demo episodes.
- **Neither has:** replay, fork, cross-run notes with evidence, claim checks, or a told/experience split.

**Adopted:**
- **lmgame-reflect** is a named writer baseline arm (§4.5, §6.3). It is reimplemented in our writer setting rather than imported, so the arms differ only in the memory design.
- **lmgame's comparable progress metric** (furthest x until all lives are lost) is reported beside deaths per act (§6.3).
- **Their name masking** is the precedent for ladder rung 2 (§5).
- **Their terms** are used where we name things: `action_mapping` for the Phase B button map (§3.6).
- **Also adopted:**
  - from ExpeL: curation operations, failure vs success comparison, and its controls;
  - from Reflexion: a small buffer, and a writer that sees the outcome.

**Deferred:**
- Voyager's verify-before-keep;
- a Gym-style wrapper (`reset`/`step` over `act`), as a post-write-up interop item (§7).

**New here:**
- cross-session notes with evidence run and tick;
- `--at` and claim checks;
- channel-level gating;
- per-arm notebooks on replay-verified forked states;
- the writer/reader model split as a variable;
- layout and physics rungs from fixed states (§5).

### 6.2 Levelset, checkpoint and pilot

**Levelset (owner decision, 2026-11-28):** SDLPoP's **original levels, from level 2 on, with the disguise**. Nothing is downloaded now.
- A community levelset ("Demo by Suave Prince", "SNES-PC-set") gets a download OK **only if** blind note grading (§6.4) shows the notes are mostly generic prior knowledge.
- Level 1 is excluded because it is the most famous.
- The adapter's starts 2-14 are each covered by one 62-tick assisted run so far, so their hazards are unknown and the pilot must find them.

**Pilot** (data never enter a test), with disjoint seeds where the state allows:
- 6 `play` sessions at each of about 4 candidate checkpoints, about $0.7, disguised. Candidates:
  - the starts of levels 2, 3, 4 and 5 (tick 0);
  - after a first survey, a mid-level state in front of the first hazard that kills.

  Level 1 and the start-7 fall are excluded, the fall because it is too short.
- A **mechanism pilot**: 3 `learn` writers (about $0.3), checking resume, `--at`, the costs and note counts.
- 3 `learn-free` sessions (about $0.15), to see whether free writers write 2 or more notes.
- A leak check under the lexicon.

**Deterministic choice rule (pre-registered before the pilot):**
- **Checkpoint:** the earliest-tick candidate with at least 3 of 6 sessions dying within 40 acts.
- **Route:** the progress waypoints, an ordered list of (room, column), taken from 3 or more pilot runs.
- **Session length:** 40 acts, unless the median is below 20.

### 6.3 Design

**Arms.** Readers are Haiku with preset `read`, all at the same forked state, in a fixed interleaved order, with prompt bytes identical across arms.
- **reflect** (ours): reads one of **6 independent chain notebooks**, 4 readers per chain, **24 in total**. The notes have evidence ticks (`--at`) and optional claims.
- **lmgame-reflect** (the prior-art baseline): reads one of 6 independent lmgame-reflect chain notebooks, 4 readers per chain, 24 in total.
- **none:** an empty notebook, **24 readers**. This is the ladder's rung-1 arm when the state matches.

The 24 readers are spread over 6 chains rather than 3 × 8. The simulated power is the same (below), and more independent notebooks cover more of the space of what reflection writes.

**Writers:** two kinds of chain, 6 chains of each. Each chain is 2 sequential Haiku play sessions at the checkpoint on its own notebook, starting empty. A third writer is added only if the pilot shows notes still changing after 2.
- **Ours:** `learn` (reflect-self, §4.1).
- **lmgame-reflect:** play with memory off, then the §4.5 writer call, with the writer model set to Haiku, so the design and not the model differs.

The notes shown to readers are recorded verbatim.

**Free arm:** not in the confirmatory study. It is funded later only if pilot free writers write 2 or more notes [owner to confirm].

**Primary:** deaths per act, computed per session as deaths after the fork divided by acts.
- Test: reflect vs none, two-sided Mann-Whitney by **Monte-Carlo permutation** (100,000 label shuffles, fixed seed, tie-aware), with Cliff's δ. Exact enumeration (`mwu_exact`) takes 29 s at 12 vs 12, but C(48,24) ≈ 3×10¹³ splits at 24 vs 24 is infeasible. The Monte-Carlo p has standard error ≤ 0.0016 at p = 0.05.
- CI: permutation inversion (shift test); not a percentile bootstrap, which is anti-conservative at small n.
- **Scope:** "these 3 notebooks vs none".
- **Scope:** "these 6 notebooks vs none".
- **Positive** if p < 0.05 (Holm, §6.3 key secondary) **and** δ < 0 in at least 5 of the 6 chains.
- The per-chain table is the main evidence.
- A chain-level sign test (6 chains vs none) is reported descriptively.

**Power** (simulated, 1500 runs per cell, normal-approximation MWU on continuous outcomes; ties in deaths per act will lower these a little):

| per arm | true δ | P(significant, α .05) | P(significant, α .025, Holm worst case) | P(positive rule) | P(clear null) |
|---|---|---|---|---|---|
| 12 (3 × 4) | −0.4 | 0.39 | 0.26 | 0.38 | 0.02 |
| **24 (6 × 4)** | **−0.4** | **0.67** | **0.59** | **0.66** | 0.02 |
| 24 (6 × 4), chain sd 0.3 | −0.4 | 0.64 | 0.56 | 0.62 | 0.03 |
| 24 (6 × 4) | −0.77 | 1.00 | 1.00 | 1.00 | 0 |
| 24 (6 × 4) | 0 | 0.03 (false positive) | 0.01 | 0.03 | **0.67** |

- At 24 per arm, a true δ of −0.4 (the smallest effect of interest) is detected about 2 times in 3, against about 2 in 5 at 12.
- A true null gives a clear null about 2 times in 3, against about 2 in 5 at 12.
- "Inconclusive" remains possible, and the pre-registration says so.

**Key secondary (pre-registered): ours vs lmgame-reflect, deaths per act.**
- Same test and the same per-chain rule as the primary.
- Holm correction across this test and the primary.
- This is the comparison that shows whether our design adds anything over the published one. The lmgame-reflect vs none result is reported, but it is exploratory.

**Clear null:** the δ 95% CI lower bound > −0.4, i.e. it excludes the smallest effect of interest (rates in the power table).

**Progress:** a descriptive co-measure. If deaths fall but median progress is more than 1 waypoint lower, the result is labelled "more cautious".

**Secondaries** (exploratory, with no alpha adjustment):
- **the lmgame-compatible progress metric**, so numbers can be compared with lmgame-Bench:
  - Mari0: the furthest x until all lives are lost (game over), exactly their Mario metric;
  - SDLPoP has unlimited restarts, so its analogue is the furthest route waypoint before the first level restart. It isn't identical to theirs, and is labelled so;
- total deaths / total acts, and deaths per 1000 ticks;
- **acts to first death at the checkpoint** (censored). Deaths after a restart happen at the level start, not the checkpoint, so this is the cleanest same-state measure;
- the writers' curve (descriptive; chain session 1 is none-like but is not pooled);
- notes per writer;
- **note-kind evaluation** (§6.4), done before unblinding;
- a transfer cell: 8 readers per arm at a nearby state.

**Claim wording:** "same-state benefit of these reflection notebooks", not SDLPoP skill.

**Pre-registered exclusions:**
- INVALID rows are listed and excluded; no silent reruns.
- A leak hit in a disguised arm makes the session INVALID.
- **Zero-act readers:** reported per arm. The primary excludes them (rate undefined), with a sensitivity analysis counting them as rate 0 and as the worst case.
- **A failed writer** keeps its partial notes and is replaced once. A second failure ends the chain at its current notebook.
- **A chain with fewer than 2 notes** gets one replacement chain. If that also fails, the result is "reflection writes too little to test", the done-criterion is not met, and no clear null is claimed.
- No interim peeks. A cost stop at 80% of the cap.

**Cost:**

| item | estimate |
|---|---|
| pilots (checkpoints $0.7, mechanism $0.3, free $0.15) | $1.15 |
| ladder rung 2 with recognition probe (§5) | $1.0 |
| our writers, 12 × about $0.06 | $0.72 |
| lmgame-reflect writers, 12 × about $0.04 | $0.48 |
| reflect readers, 24 × about $0.035 | $0.84 |
| lmgame-reflect readers, 24 × about $0.035 | $0.84 |
| none readers, 24 (shared with rung 1) | $0.72 |
| transfer, 24 × about $0.035 | $0.84 |
| note judge, about 60 notes plus calibration (§6.4) | $0.3 |
| **total** | **≈ $6.9** |

**Cap $10, cost stop at $8** (owner, 2026-11-28). The expected $6.9 fits, so the transfer cell stays.
- **Fallback cut order**, if spend nears the stop:
  1. drop the transfer cell (−$0.84);
  2. then the free pilot.
- The confirmatory arms are never cut. The interleaved order keeps the arms balanced at any stop.
- **The Mari0 check** (§5) has its own $1 cap, **on top of** this cap.

### 6.4 Note-kind evaluation: an LLM judge, advisory until calibrated

**Rubric, per shown note:**
- **kind:**
  - general game mechanics;
  - level-specific route;
  - caution-only;
  - prior-knowledge-looking (names a fact the writer couldn't have observed in its runs, e.g. a later level, an item's hidden effect);
- **correctness:** true / false / unverifiable. Checked against the trace where possible: the evidence run and tick, deaths and positions from the events, and the claim checker for `--claim` notes.

**Judge:**
- One model, the rubric as a fixed prompt, temperature 0.
- Input: the note text, the evidence excerpt (the events around `--at`, from `recap`; told-free), and the lexicon map, so it can see through the disguise.
- It never sees the arm or the outcome.

**Calibration, before it is trusted** (approved by the owner, 2026-11-28):
1. The owner hand-labels a random sample: about 20 notes, stratified by arm, blind to arm.
2. The judge must agree with the owner on kind for at least 80% of them, and on correctness for at least 80% of the checkable ones. Otherwise it stays advisory, and the owner's labels are used for the reported table.
3. The pre-registration fixes the agreement threshold. Earlier AI playtest judges here overrated results, so the judge's numbers are **advisory until calibrated**.

**Use:**
- the note-kind table per arm;
- the levelset gate (§6.2): a "mostly prior-knowledge-looking" verdict, calibrated, triggers the community-levelset question;
- the recognition-probe coding (§5).

---

## 7. Open (not in this version)

- ExpeL importance votes.
- Verify-before-keep (Voyager; death-position claims).
- Ranking checked notes first.
- Reflection in the autoplay planner.
- Concurrent writers.
- A recap-only arm (raw experience without a writer).
- A length placebo arm.
- Per-setting env vars.
- **A Gym-style interop wrapper** (`reset`/`step` over `act`, observation text, the lmgame/BALROG shape). This is a post-write-up item; it isn't built now.
- Both adapters send `protocol "playtrace/0"`, while PROTOCOL.md documents `/1`; check it.

## 8. Owner decisions (2026-11-28) and remaining questions

**Decided:**
1. **The reading rule** (§2.2): approved.
2. **Labels, not gates** (§2.3): approved as the default. Source/model filtering and the note cap are now settings (`memory.filter`, `memory.shown`).
3. **Presets** (§1.5): approved. `teach` is renamed `told`.
4. **The flag stop:** lifted for the memory study once §1 Phase A ships.
5. **The levelset:** original levels from level 2 on, with the disguise, and no download. A community levelset only if graded notes are mostly generic prior knowledge.
6. **ExpeL:** deferred; lmgame-reflect is the writer baseline.
7. **The Mari0 disguise check:** yes, after Phase A, cap $1. The ladder runs rung by rung, with the recognition probe.
8. **Budget:** 24 readers per arm, cap $8, stop at 80%.

**New in draft 3:**
- the declarative run config and study manifest (§1.8);
- the LLM note judge with calibration (§6.4);
- the recognition probe (§5).

**Draft 4 (owner, 2026-11-28):**
1. **Config format:** TOML, one format only.
2. **Budget:** cap $10, stop $8. The transfer cell stays, and the cut order remains as a fallback.
3. **The Mari0 check's $1** is on top of the study cap.
4. **Judge calibration:** about 20 owner labels, ≥ 80% agreement.
5. **The recognition question** resumes the player's session.

**Consistency fixes (agent-UX review):**
- (a) `--at` is optional on closed reflect runs, with evidence defaulting to `run_end`. §4.1 and §4.5 now agree.
- (b) `PLAYTRACE_ROLE` is in the §1.4 environment table.

**Confirmed (2026-11-28):** the data policy per model (§1.8).

**Build:** the owner said build Phase A.
- Order: §0, except that the pilots (§0.4) run after steps 5-9, because they need the lexicon and the reflect turn.
- The owner gate stays at the confirmatory study: pilots, then a frozen pre-registration, then STOP.
