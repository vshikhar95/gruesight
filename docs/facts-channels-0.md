# Fact channels and the notebook

**Status (2026-12-29): built**, except the `oracle` channel: `told`, `experience` and the genre primer (`src/facts.rs`, `src/experience.rs`), and the notebook (`src/notebook.rs`; since schema 2 its notes are in the database and the file is written from them, see `docs/player-data-design.md`). The text below is the design of 2026-11-25; where it differs, the code and `PROTOCOL.md` are right.

Sections 11 and 12 moved here from `docs/view-platformer-1.md` (not published) (the section numbers are kept so every "11.x" and "12.x" reference in that doc still points here). Revised 2026-11-25 after a three-lens review (why-auditor, agent-UX, deterministic replay); the review log is at the end. The view spec keeps the A/B arms (its 9.1), the measured constants (8.4) and the open questions.

## 11. How a fact reaches the player

**Why.** Adapter hints became instructions. NX told the model "a full jump is 2 tiles" and the truth is 3.05 (nxengine notes section 10); models followed the hint instead of trying jumps, and the blind-play results were all played under it. A model should learn physics by trying, during the run, and keep what it learns (12). Facts reach the player through four channels; each is a switch: `--facts told,experience,oracle` (any subset, or `none`), recorded in the config segment and an optional `Header.facts`. The genre primer is not a switch: it is always on.

| Channel | Fact comes from | blind | strict | assisted | Provenance | Replay |
|---|---|---|---|---|---|---|
| **Genre primer** (told, genre level) | one fixed sentence in the `platformer/0` profile, no numbers, same for every game | **on** | **on** | on | `src: profile`, never authored by an adapter | text only, constant |
| **Told, game level** (manual, tutorial) | adapter text and constants | **off** | **off** | on by default (decided 2026-11-25); stage 1 of the A/B (N vs T vs T-wrong) decides whether it stays | authored, or derived from constants | text only |
| **Experience** | the player's own trace: events plus its inputs | **on** | **on** | on | derived | events are compared; lines are rebuilt from them |
| **Oracle** (optional, C adapters only in v0) | forward simulation in a forked child | n/a | n/a | opt-in, `--facts oracle` | `derived`, `how: simulated` | never replays; perceive is pure (11.4) |
| **Skill** | weights (W4: fine-tuned System 1) | n/a | n/a | n/a | n/a | n/a |

Skill is a one-line pointer: a fine-tuned policy carries the facts in its weights (roadmap item W4); it reads the same events and inputs and is out of scope here.

**Genre primer text** (the whole thing, in the profile key, tagged `profile`): "In platformers, holding jump longer usually goes higher; try things to learn the controls." No number may appear in it (lint checks). `strict_view` keeps it: `profile` is not `authored`.

### 11.1 Interface versus told

| Class | Rule | Gated |
|---|---|---|
| **interface** | what a button or command does, or a unit or rate, with **no number about the world's response** | never |
| **told** | how the world responds: speeds, jump heights, rules, tactics, "X clears Y" | by `--facts told` |

**Test:** "would this still be true if the physics were retuned?" Yes = interface ("jump is the A button", "50 ticks per second"). No = told.

**Prefix.** An adapter tags told text with the prefix `told: ` (hints and `rule`) and oracle text with `simulated: `. Matching is **exact and case-sensitive** against this **closed set** (`told:`, `simulated:`); SKILL.md documents it. Why a prefix: the v1 `hello.hints` is frozen as `[string]`; a v2 `hello` should replace the prefix with structured hints. Lint warns on a near miss (`Told:`, `told :`, `tolld:`) and on an untagged hint that has a digit next to a unit word (tiles, px, frames, s) or a physics word (jump, rise, speed, fall, gravity).

**Per-game test.** With every channel off, the hint list the player sees must equal the game's interface-only list, byte for byte.

### 11.2 Told: carriers and re-tagging

| Carrier today | What it is | Under `--strict` |
|---|---|---|
| `hello.hints: [string]` | printed by `new`/`session` as `hint: ...` (`main.rs:498`); copied to `Header.hints`; sent as planner input `hints` (`autoplay.rs:363`) | none shown: authored by definition |
| `Perception.lines[]` `{source, text, rule?}` | derived or game lines; `text` is their join | `authored` lines dropped |
| `ui.prompts` and drawn text | the game's own HUD text, `source: game` | kept; it is on screen for a human |
| view `physics`, `reach` | experimental tier; told by name | `reach` and `physics` are derived, kept |

| Option for the tag | Verdict |
|---|---|
| Core classifies by `sources`/`authored` | Not enough: every hint is authored and mixes interface with told |
| New field `hello.hints_told` | Changes the frozen v1 `hello`; an older core ignores it and the hints silently vanish |
| **Adapter-side prefix (chosen)** | `hello` stays `hints: [string]`. An older core prints `hint: told: ...`, harmless. For perception lines the prefix goes on `rule` |

Core behaviour: untagged hints print as today (not under strict); `told:` hints and lines print only when told is on, in `new`/`session`, the planner input `hints` and the rendered text. `Header.hints` keeps the original strings, prefix included. A line stream the core cannot filter (no `lines`) keeps its text and lint warns. Adapters split mixed hints into separate strings.

**Inventory** (read from the adapters):

| Game | Interface (stays) | **Told** (re-tag `told: `) |
|---|---|---|
| NXEngine (`adapter.cpp` 567) | "50 ticks per second"; dialogue release-between-pages; "doors: stand in front and press down"; "16-pixel tiles, Quote about 1 tile"; "a jump starts only on a fresh press" (split off) | the **momentum** hint (walk speed, frames to top speed, skid); the **jumping** hint (tap rise, full rise and frames, "just clears a wall N tiles high"); line "Ledges within one jump from standing ..." (formula from constants, not simulated: the oracle replaces it) |
| Mari0 (`adapter.lua` 258) | time frozen, `step N`, 60 per second, 3 lives; controls list and "release jump before the next"; "the grid is one character per tile" | the numbers inside the controls hint (walk 6.4, run 9 tiles/s, tap 2.4, hold 5 high and 6 across); "stomp enemies, pits kill, hit ? and brick blocks from below, clock 400 at about 2.5 per second"; the portal-gun manual |
| SDLPoP (`adapter.c` 651) | 12 ticks per second, use `step 4..12`; "after dying hold shift to restart"; **"hold SHIFT while jumping up toward a ledge to grab it; press up to climb, release shift to drop; shift plus a direction is a careful step; shift next to a potion or sword picks it up"** (re-tagged **interface**: it says what the button does and states no number about the world's response) | none |

Adapter edits are text only (retag and split about 10 hint strings); no change to `hello`, `Perception` or hashes.

### 11.3 Experience: events from the game, lines from the core

**Events** are **experimental kinds**, emitted by NXEngine first. They are **not** standard kinds: PROTOCOL.md admits a standard kind only when 3 adapters carry it, a core consumer reads it and it is unchanged across two real games. **Status: 0 adapters emit them.** Promotion follows that rule; until then lint warns on unknown data, never fails. `button` (the core derives it from `inputs.jsonl`) and `bump` are cut from v0. All positions are integer tenths of a tile (centre anchor, y down); adapters emit integers or fixed point, never floats; the core's rounding is integer arithmetic only.

| Kind | data | Stamped at |
|---|---|---|
| `takeoff` | `flight`, `x`, `y`, `cause: "jump" \| "fall" \| "other"` | the tick the player is first not supported (or tick 0 if it spawns airborne: `cause other`) |
| `apex` | `flight`, `x`, `y` (the true apex position), `at_tick` | the **detection tick** (below), not the apex tick |
| `land` | `flight`, `x`, `y`, `hp_lost?` | the first tick supported again; swimming, climbing and hanging are not flights (no events) |

An airborne re-jump emits a new `takeoff` (next `flight` id); the earlier flight closes there. Walk-off flights whose height never beats the takeoff height emit no `apex`.

**Detector** (adapter side, in the tick loop; it must run every game tick, including ticks inside a multi-tick `step`):

| Rule | Definition |
|---|---|
| State | `prev_supported`, `airborne`, `flight`, `best_pos` and `best_tick` (internal, unrounded, integer subpixels). **Reset in `reset`; included in `state_hash` and `state_dump`**, so fork and replay cannot lose it |
| Tick 0 | state is set from the first tick after `reset` without a transition. Spawning airborne sets `airborne` and emits `takeoff` cause `other` at tick 0 |
| Debounce | by fixed state conditions only, never lookahead: `takeoff` needs `prev_supported` and now unsupported; `land` needs `airborne` and now supported. "Supported" is one adapter predicate on the current state (no multi-tick filter) |
| Apex | **by position, never the sign of `vy`.** While airborne, a tick whose height is better than or equal to `best_pos` updates `best_pos`/`best_tick`. The apex is the **last tick before the first strictly worse value** (ties on the unrounded position go to the last tied tick) |
| Detection tick | the apex is known one tick late, so the event is stamped at `at_tick + 1` (the first strictly worse tick). If the flight ends first (landing, re-jump), it is stamped at that tick. This keeps the replay tick rule `prev < tick <= end`, split-invariance and fork exact |
| Landing at the apex | no worse value ever arrives: the apex is the last airborne tick holding `best_pos`, stamped on the land tick |
| Order inside a tick | total order **land, takeoff, apex**, ties by `flight` id. A consumer pairs by `flight`, never by position in the list |

**Join.** The core never sees held buttons in events; it reads `inputs.jsonl` (RLE `{buttons, frames}`, the source of truth for `act`, `session` and autoplay).

1. Expand to per-tick held sets (the step ending at tick t holds that set).
2. For a `takeoff` with cause `jump`: the jump button J is the one whose press begins in the takeoff step (none = flight is `held ?`). Press tick p = start of the contiguous run of J containing the takeoff step; release tick r = first tick at or after p without J, capped at the `land` tick. `hold = r - p` frames. If J was already held before the previous landing, p is unknown: the flight counts as `held ?`.
3. **Decisions in the hold:** the number of autoplay decisions (and how many answered yes to J) whose steps lie inside p..r, with the step interval read from the config segment. Holds are shown as frames plus decisions (a policy can act on that; seconds it cannot).
4. A flight = a `takeoff` to the next `land` or `takeoff` of the same `flight` id. `rose = takeoff.y - apex.y` (tenths), `across = |land.x - takeoff.x|`. A flight still in the air at the observation tick is not shown.

**Window and rendering** (one renderer in the core, `experience-text/0`, recorded in the config segment next to `view_renderer`). The window covers the **current run** at or before the observation tick, including the inherited prefix of a fork; the renderer filters events to `<= obs_tick`. (Asymmetry on purpose: deltas reset per autoplay invocation, the window does not.)

| Rule | Value |
|---|---|
| Buckets | jumps grouped by hold frames in buckets of 4 frames (tunable), at most 4 shown, most recently seen kept |
| Retention | the last **k = 3** flights per bucket, plus a sticky **best so far** (highest `rose`) per bucket. k is tunable; ablate k = 1, 3, 6 |
| Unknown holds | a flight with `held ?` is counted, not averaged: "2 flights, hold unknown" |
| Numbers | integer tenths, rounded half away from zero, **with units on every number**: "rose 1.7 tiles, 3.8 tiles across". Counts as "once", "2 times". Falls grouped by drop in whole tiles (at most 3) |
| Absent facts | a line is absent when there is nothing to say; a **cold start** prints `EXPERIENCE jumps: none yet` |
| Causes | if `bump` returns later, a bump names its cause (ceiling or wall) |

```
EXPERIENCE jumps (3 per hold, best marked *): held 13 frames (1 yes at 0.25 s): rose 1.7 tiles, 3.8 tiles across (2 times); held 38 frames (3 yes at 0.25 s): rose 3.0 tiles*, 4.1 tiles across; 2 flights, hold unknown.
EXPERIENCE falls: dropped 3 tiles, no damage (2 times); dropped 6 tiles, lost 1 hp.
EXPERIENCE run: 12 frames covered 4.0 tiles
```

**Run speed.** The KEY line drops its run-speed words and keeps only the tick rate, so KEY stays a single variant. The `EXPERIENCE run` line replaces it: the last grounded stretch with a constant horizontal button, read from the two stored observations bracketing it (positions in tenths) and `inputs.jsonl`. It needs prior-step positions in the trace; if traces do not keep them it becomes a fourth experimental event kind (decide at build). Re-measure the KEY and EXPERIENCE token cost once built (not measured; the earlier estimate of about 50 pieces for the jumps line is unverified).

**Where the lines enter.** The core appends the experience lines to the observation's `lines` and **recomputes `text` before the policy input is built**, in live play and in export, so both paths see the same string. Provenance `derived`, never authored, so strict keeps them. Experience events are removed from `deltas` (they would repeat the line). Cut order (view spec 4.2): falls, then `EXPERIENCE run`, then reach, then NOTES (12); the jumps line is never cut. **Test:** live `text` equals replay-rebuilt `text` at a fork point and across an autoplay resume.

**Cold start (the learning loop).** The genre primer plus `EXPERIENCE jumps: none yet` is the whole game-level start under blind. With an empty notebook the planner's first goal on a new game is "learn the controls" (try jumps with different holds). Measured by the exploration metric in the view spec 9.1.

**Replay consumers.**

| Consumer | Rule |
|---|---|
| `replay --against-head` | a recorded header that does not declare the experimental kinds treats new events as **added**, not a regression. Retrofitting NX changes its event stream: fixtures need re-pinning or regenerating (view spec 8.1) |
| Stuck trigger, coverage, check activity tests, gameplay and timeline projections, export `outcome` | the experience kinds are **excluded** (a jump is not progress and must not reset a stuck counter) |
| Old runs | a run keeps the adapter commit it was pinned to, so it replays with no such events and shows no EXPERIENCE line; an unpinned run replays on the current adapter and breaks at its first flight, as for any adapter change |

### 11.4 Oracle (assisted only, C adapters in v0)

The adapter answers "what would a tap, a full jump and a running jump do from here". **v0 oracle is NX and SDLPoP only (C).** A Lua adapter (Mari0 is the worst case: LuaJIT `math.random`, table aliasing, `pairs` order, closures, userdata) needs an adapter-owned snapshotable PRNG replacing `math.random`, or a stateless `hash(seed, tick, system)` RNG, before it can have an oracle.

| Item | Rule |
|---|---|
| Method | **`fork()`**: simulate in a child process and return JSON over a pipe, so purity holds by construction (the parent's state is never touched). Without fork, restore **in place** and run the check below |
| Probes | from the current state with the buttons forced from tick 0: `tap` (1 frame), `full` (held past the apex), each `still`, `walk`, `run` where the game has them; simulate to landing (cap 3 s) |
| Output | `Perception.lines` entries `source: derived`, `rule: "simulated: ..."`, e.g. `ORACLE full jump from here rises 3.0 tiles and lands 4.1 tiles right, 1 up; tap rises 1.3 tiles`. It also catches ceilings, water and momentum, which a formula cannot |
| Restore check (non-fork path) | `state_hash` before = after is **not enough** (it misses RNG, timers, input edge state, detector state, id counters, camera and culling). Take a **second full snapshot** after restore and compare it with the first with the **same serializer** (Lua: aliasing encoded by visitation id). Sinks off: no events, files or sound |
| On failure | the core closes the run and abandons the process; an `internal` error, never a silent answer |
| Request | an OPTIONAL `facts` field on the `perceive` request (`"facts": ["oracle"]`), allowed by the v1 rule (optional additions do not bump). The core asks only when it needs the oracle; lint and stress can force it. **Per-tick cache:** one oracle result per tick |
| Autoplay | an autoplay run with the oracle on is **replay-verified before it returns**, the same check `fork` does |
| Gate | lines whose `rule` starts `simulated:` print only with oracle on |

**Purity tests** (`lint --stress`, 6.3 of the view spec):

| Test | Passes when |
|---|---|
| double perceive | two oracle perceives at one tick are **byte-equal** |
| `state_dump` | compared before and after an oracle perceive: equal |
| P3 vs P1 events | process P3 (oracle before every step) and P1 (never): the **per-step event multisets** are equal, not only the hashes |
| P3 vs P1 text | the blind text from P3, taken after its oracle perceives, equals P1's blind text |

**Stress cost (estimate, not measured).** Each oracle perceive simulates up to 3 probes x 3 s of game time (about 450 ticks per probe at 50 Hz) plus one fork. A 200-step P3 run costs about 270k extra ticks and 200 forks; run it in CI on demand, never per commit.

## 12. Harness memory: a per-game notebook

What a player learns survives the run: a notebook of short plain-text facts, written by the agent or the planner at their own choice, read by the planner (and optionally the policy) in later runs. Entries are **hypotheses**: they never override observations. Scope: entries, `playtrace note` and `playtrace notes`, planner reads and appends, a contradiction flag; strict keeps the notebook.

### 12.1 Entry, location, concurrency

```jsonc
{"id": "3f9a1c2e", "fact": "a full jump rises 3 tiles; hold at least 38 frames",
 "evidence": [{"run": "20261125T191131Z-s9", "tick": 5000, "event_ids": ["4968:takeoff:0", "4990:land:0"]}],
 "by": "agent", "created": "2026-11-25T19:40:02Z", "build": "0151528",
 "writer": {"mode": "blind", "strict": true, "facts": ["experience"]},
 "replaces": "9c0de411", "retracted": false,
 "claim": {"key": "full_jump_rise", "tenths": 30}}   // replaces, retracted, claim optional

The model never writes this: it runs `playtrace note` with plain text. Every field except `fact` is added by the tool.
```

| Field | Rule |
|---|---|
| `id` | content-derived: first 8 hex chars of sha256(`fact` + `\|` + `claim` + `\|` + `evidence`). A duplicate append is a **no-op** |
| `evidence` | **automatic**: the run, the tick and the ids of the last few events at that tick (`tick:kind:n`, `n` the index among that kind's events at that tick, sorted by canonical JSON). The model supplies none |
| `by` | set by the tool: `agent` from the agent shell, `planner` from autoplay, `human` with `--by human` |
| `build` | the game build (pinned commit) of the run, added by the tool. An entry on a different build shows `[old build]` |
| `writer` | the run mode, strict flag and facts set **taken from the run header by the core**, never self-asserted |
| `created` | informational; **never enters the policy input** |
| `replaces`, `retracted` | curation by the model: `note --replaces <id> "..."` supersedes an entry, `note --replaces <id> --retract` retracts one. The **latest entry wins**; `notes --all` shows the history |
| `claim` | optional and tool-assisted: `--claim key=value` (closed key set below); the tool converts the value to tenths and checks it against the run. Plain text without `--claim` is stored as is and shows `[unchecked]` |

| Claim key | Observed value (from the experience window) | Tolerance (relative, in integer tenths; tunable) |
|---|---|---|
| `tap_rise` | best `rose` in the shortest hold bucket | 20% |
| `full_jump_rise` | best `rose` of flights held at least the game's apex time (view spec 8.4) | 10% |
| `full_jump_across` | `across` of those flights | 15% |

`max_safe_drop` is dropped. A claim is **contradicted** when |observed - claimed| exceeds the key's tolerance of the claimed value.

| Question | Answer |
|---|---|
| Where | **`<runs_dir>/notebook.jsonl`**, the game's runs folder (already git-ignored; decided 2026-11-25). `--notebook PATH` selects another file: an **arm namespace**, so A/B arms do not share one |
| Corrections | the model curates: `--replaces <id>` or `--replaces <id> --retract` (a new entry; the **latest entry wins**). `notes --all` shows superseded and retracted entries |
| Concurrency | scenario: parallel A/B runs on one game dir appending at once. Use **`flock`**, advisory and per file; lines are capped at 2 KiB, one `write` on an `O_APPEND` file. Before appending, check the last byte: a torn last line (no newline) gets a newline first, so it stays isolated. Readers skip torn lines (warn) |
| Reproducibility | the **run-local snapshot** is authoritative; the game notebook is best effort. There is **no live sharing mid-run** between runs: a run sees the notebook as it was at its snapshot |
| Strict | keeps the notebook, with the provenance filter below |

**Provenance filter (against laundering and arm contamination).** A blind or strict reader **ignores** entries whose `writer` shows told or oracle on, and entries without run evidence (every tool-written entry has it). `by: human` entries are excluded from strict.

### 12.2 CLI

`playtrace note <run> "..." [--replaces <id> [--retract]] [--claim key=value] [--by human]`: the text is plain. The tool verifies the run exists, then adds the metadata itself: run, tick (the run's last), build, `writer` (from the header), the ids of the last few events as automatic evidence, `by` and the content id. **No `--events` and no hand-written JSON**; `--claim` is optional and needs nothing else. The CLI echoes the note in the form the reader will see (with its status tag). `playtrace notes <game> [--json] [--all] [--notebook PATH] [--check <run>]` lists entries; `--check` runs 12.4 (given a run, it uses **that run's snapshot**; an evidence run that is missing is reported as missing, not as contradicted). Haiku calls both from the agent shell.

### 12.3 Autoplay and the replay contract

`--notes off|planner|both` (default **off** until the A/B measures it) controls only whether the notebook is **shown** and the `note` command is offered. **Writing is always the model's own choice**: it is never prompted, required or forced (the owner rejected forced note-taking: stated intent is not action). With notes on, the planner may append at its summary points. At the start of an invocation the core writes the notebook, filtered by the provenance rule, to a **content-addressed snapshot** `<run>/autoplay/notes/<sha256>.jsonl` and records its hash in that invocation's config segment (a resume writes a new snapshot; the old one is never overwritten). The planner reads fresh at each call and may append (its own choice), to the notebook only. The `decision` and `goal` events carry `notes: {n, sha256}`: `n` complete lines of the snapshot, measured **when the policy input is written, before the planner's own append**, and the hash of those lines' raw bytes (torn lines skipped). `export-imitation` rebuilds the policy input by replay plus the first `n` lines of the referenced snapshot. **A fork copies the snapshots of the segments it retains.** `notes_missing` applies only to old runs without snapshots, and those examples are **excluded from export by default**. **Replay never reads the notebook or any snapshot**: hashes and events cannot depend on it.

### 12.4 Display and contradiction

The planner input shows a "NOTES" block, below the observation, headed "NOTES (yours, may be wrong)":

| Rule | Value |
|---|---|
| Status tag on every note | `[checked: ok]`, `[contradicted: saw 3.0]`, `[unchecked]` (free text, no claim) or `[old build]` |
| Order and size | contradicted notes rank last; at most 5, shown as "5 of 12" |
| Form | the short id and the fact; **evidence is never rendered** |
| Cut order | NOTES goes after `reach` in the cut order (view spec 4.2) |

`notes --check` and `lint` warn on contradictions and on unreadable lines.

## Review log

| Finding | Resolution |
|---|---|
| 3-adapter rule unmet, 0 adapters emit | kinds are experimental, NX first, promotion per PROTOCOL.md; `button`, `bump` and the "Evidence:" claim cut (11.3) |
| `apex` known one tick late | stamped at the detection tick with `at_tick` in data; ties by position; landing-at-apex defined (11.3) |
| detector state | per tick, reset in `reset`, in `state_hash` and `state_dump`; tick 0 and debounce defined (11.3) |
| oracle purity | fork(), second snapshot, C only in v0, failure closes the run, replay-verify, `facts` field on perceive, per-tick cache, purity tests, cost (11.4) |
| notebook snapshot overwritten | content-addressed snapshots per config segment, fork copies them (12.3) |
| holds in seconds | frames plus decision count; integer tenths from adapters (11.3) |
| cold start | genre primer, `EXPERIENCE jumps: none yet`, "learn the controls" goal (11, 11.3) |
| told versus interface, prefix | decision rule and test, SDLPoP re-tag, closed prefix set, lint, per-game test (11.1, 11.2) |
| KEY run speed, experience window | `EXPERIENCE run` line; k=3 per bucket plus sticky best; units on numbers (11.3) |
| notebook scope, provenance, display | simplified corrections, flock, content ids, `writer`, `--notebook`, status tags (12) |
| 2026-11-25 owner decisions | told on in assisted, tested by stage 1 (11); notebook at `<runs_dir>/notebook.jsonl`; plain-text writing, automatic metadata and evidence, `--replaces`/`--retract`; `--notes` gates display only (12) |
| replay consumers | added-not-regression, excluded kinds, total order, recomputed text, live-equals-replay test (11.3) |
