# playtrace roadmap

Direction and later items, carried over from the owner's earlier planning notes (2026-11-25 to 2026-11-28) and reconciled with the current docs. Where an older point conflicts with a newer doc, it is marked **Superseded** with a link. Current state and open work: HANDOFF.md (not published). Release list: release-checklist.md (not published).

## 1. North star

Anyone can point a general model at any game and have it play, learn and report, with text only.

| Layer | What it is | Status |
|---|---|---|
| 1. Adapter | a skill plus a language/engine SDK writes one when none exists | Lua and C SDKs; four adapters (SDLPoP, NXEngine-evo, Mari0, Hawkthorne). Missing: C#/Unity, GDScript/Godot, JS SDKs; a closed-source route (W3) |
| 2. View profile per genre | the adapter translates the game into one shared format; genre lives here, never in the core | `platformer/1` spec: [view-platformer-1.md](view-platformer-1.md) |
| 3. Core | replay, fork, checks, projections, bundles, judges; genre-agnostic | exists |
| 4. Player connectors | any general model through Claude Code, Codex, or a raw-API tool loop | **Superseded** (earlier text said Codex was only a judge and no tool-loop player existed): the manifest `[player]` block now picks claude-cli, codex-cli or tool-loop, see HANDOFF.md (not published) 4.6 and 7 |
| 5. Memory | a per-game notebook of learned facts with evidence | the [memory ladder](memory-ladder.md) |
| 6. System 1 | a small local model for speed, optionally fine-tuned on the game as it plays | autoplay exists; fine-tuning is W4, not started |

Notebook before fine-tuning: cheap, readable, works with every model. Fine-tuning is the heavy, optional version.

## 2. Direction

**Why:** playtrace is a reproducible test rig for LLM game agents. Its first question is whether an agent with a notebook gets better, from its own play, at a game it has not seen. The harness grows only as far as that needs, and each answer is written up in public. Only work that is useful and not already done elsewhere counts.

One thread at a time, in this order:

1. **Memory (now).** Testbed: SDLPoP (richer actions than Mario, custom levelsets so layout knowledge can come only from play). Read lmgame-Bench/GamingAgent's memory modules and ExpeL before building; ExpeL-style insight extraction is one writer baseline.
   - **Superseded:** the original done-when ("n >= 12 per arm, at least 3 notebooks") counted readers. The chain is now the sample, with at least 12 chains: [memory-ladder.md](memory-ladder.md).
   - **Superseded:** the study plan and results are in [sdlpop-memory-study-prereg.md](sdlpop-memory-study-prereg.md) and [sdlpop-pilot-2026-11-28.md](sdlpop-pilot-2026-11-28.md); memory-1 is reported as inconclusive.
   - **Side question: how much does training-data memorization help play?** Peel off what a model could remember, one layer at a time, from the same fixed states with no notes: original, names disguised (a lexicon over everything the player sees), plus custom levels, plus changed physics where the game allows. Text-task analogues: counterfactual variants (Wu et al. 2023, "Reasoning or Reciting?") and GSM-Symbolic. Whether it has been done for interactive game play is not checked. If disguising changes nothing, a game's prior matters little. **Partly answered:** 24 of 24 pilot players named the game despite disguised names, so rung 2 of the disguise axis does not hide it; custom levels are the next rung (needs the owner's OK for any download). See the "prior knowledge" axis in [memory-ladder.md](memory-ladder.md).
2. **Write-up (public).** A replayable harness for evaluating LLM agents, pre-registered tests, an audit of its own checks, and the memory result stated as measured. Plan and status: the write-up section of release-checklist.md (not published). Pushing needs the owner's OK.
3. **Executor gap (System 1 / System 2).** The planner's plans are used to fine-tune the executor so it carries plans out better. First measure how well executors follow a fixed plan today, on forked fixed states: a general model plus notes; a yes/no-per-button decision model; a small local model (llama.cpp, MLX or Ollama; vLLM needs CUDA); optionally Inkling 2 Mini (section 5). Metrics: plan completion (waypoint reached) and deaths. Fine-tune only after the gap is measured.
   - **Done when:** the gap is measured for at least 3 executors with n >= 12 per executor.
   - Design: [planner-executor-research.md](planner-executor-research.md) ("planner-guided practice" is the main experiment there; the notebook study is one arm). Memory stays first.
4. **Playtest reports** (later): death clusters, softlocks, reachability, regressions, as replay-verified facts, not LLM difficulty ratings. Comes after the research, using whatever the rig has by then.

**Stopped:** learning studies on standard Mari0 (models know Mario); the Block B main relay ([relay-design-B.md](relay-design-B.md)); new flags until the CLI consolidation (run settings set once at `new` and read by `act`, presets recorded in the run). The consolidation is covered by [run-settings-and-memory-0.md](run-settings-and-memory-0.md).

Rules for every workstream: additive only, each stream owns its own files, done-when is measured on runs, not claimed.

## 3. What learning means here

- **The agent** is the harness plus any model plus the notebook, and later System 1. Model weights are frozen; the model is the swappable engine, like the raw ability and prior experience a player brings.
- **Learning:** the agent does better on a game because of its own play in that game, measured against the same setup with no memory.
- **Who writes the notes is a setting:** the player itself, a session-end reflection, or a stronger writer reading the trace. Chosen by cost.
- **The line:** every note must trace back to evidence in the agent's own runs. Level-specific facts learned by playing (exact jumps, positions) are learning. Knowledge we hand over (adapter `told` hints, human notes) is not; it is a control.
- **Two kinds of knowledge:** *knowing what to do* ("jump the pit from one tile before the edge") fits in the notebook (the planner); *being able to do it* (holding and releasing on time) barely fits in text and is System 1, a yes/no-per-button decision model fine-tuned to follow the plan.
- **Prior knowledge:** well-known games test "can it play" but cannot separate learning from what the model already knew. A claim that the notebook makes the agent learn needs a game or level the model has not seen.
- **Evidence so far:** a weaker model may read good notes from a stronger one well (about a third as many deaths, mostly shorter steps), but that test was exploratory, chosen after the data, with the pre-registered primary null; it is transfer, not learning ([notes-probe-2026-11-28.md](notes-probe-2026-11-28.md)). Models rarely write useful notes themselves; the weak step is reflection, turning their own deaths into lessons. **Superseded:** the current rung structure, controls (floor, told ceiling, borrowed memory) and what memory-1 taught are in [memory-ladder.md](memory-ladder.md).

## 4. Later items

- **Level connectivity graph.** Rooms and ledges as nodes, moves (walk, jump, climb, drop) as edges, built from where human and agent runs actually went in replays. Gives reachability and softlock detection (areas no run leaves except by dying, areas nobody reaches), death clusters on the map, and something for the planner to plan over. A plain graph computed from traces, not a graph database. It belongs to the playtest-report phase and the viewer's map view. Related: it is the "game/level knowledge graph" of rung 2 in [memory-ladder.md](memory-ladder.md), and the SDLPoP version is [sdlpop-level-map.md](sdlpop-level-map.md).
- **Memory as a system, not a list.** "Newest N notes" stops being relevant once notebooks grow, and showing every note does not scale.
  1. Cheap: tag notes with the level and room of their evidence tick and show the notes for the current place (the harness derives the tags; see decisions in HANDOFF.md (not published) section 3).
  2. A linked store (graph or vault of linked notes) with superseding facts per entity or place.
  3. A consolidation ("dream") pass between sessions that keeps, merges, summarizes or prunes, with evidence kept for every merged fact; this may itself be a learning problem. **Superseded as a plan:** this is rung 1b (dreamer) and rung 2b/2c in [memory-ladder.md](memory-ladder.md).
  - Prior art to read first: AriGraph, Zep/Graphiti, Mem0 graph memory, Generative Agents' reflection, ExpeL's insight curation. None of their results are checked.
  - Trigger: when a relay spans several levels or a notebook outgrows its display cap.

## 5. Workstreams

**W1. Standard view.** Adapters describe the screen in different ways (prose, small ASCII, larger grids with different glyphs). A model, general or fine-tuned, should learn one format, and new adapters should not invent one. Relations are the core, the grid is optional: player state, context flags, nearby things by kind/direction/distance, derived reachability lines tagged with the rule, terrain as merged spans, an optional egocentric grid with one fixed legend. Relations scale to 3D; grids do not. Spec: [view-platformer-1.md](view-platformer-1.md).
- Learn by trying, not by being told: hints turned into instructions mislead (one adapter's hint understated a jump by a tile). Hints are a `told` category, off by default in blind runs; the default is **experience** (adapters emit takeoff/apex/land events and the core shows "your jumps so far"). An optional **oracle** mode reaches by forward simulation from an in-memory save. The notebook keeps learned facts with evidence and never overrides observations.
- Done when: all adapters emit the view beside their current text, and a blind A/B (old text vs view) on two games is no worse. `lint` warns, never fails.

**W2. A new game in a day.** Agent UX: `act` batching, `tap <button> --until <kind>`, dialogue page counts, a standard damage kind. Per-game decision cadence declared by the adapter (see the cadence probe report); start/select masked by default in autoplay. Proof: a fresh agent with only the adapter skill and the SDK writes an adapter for another open-source platformer using the W1 view, and a blind small model reaches the first checkpoint; record hours, friction, skill gaps. Depends on the W1 spec. Related: HANDOFF.md (not published) 5.4 (move checks as an adapter feature).

**W3. Closed-source games.** Route 1: an emulator adapter. A libretro core stepped in-process is deterministic, savestates make `fork` cheap, and per-game RAM maps give state without game source. Prototype on a freely licensed homebrew ROM; commercial ROMs only if the owner owns them. Route 2 (note only): engine mods (Unity BepInEx, Godot) and pixels plus vision, compared on determinism and perception quality. Done when one homebrew platformer, played blind through the emulator adapter, replays with verified hashes and emits the W1 view. Independent of W1/W2 code.

**W4. Fine-tuning (after W1; not started).** A procedural platformer adapter with randomised physics, levels and button layout as unlimited training games; the real games are the held-out test set. The learning loop as a playtest measurement: fails per challenge and escalation rate over runs give a learnability curve per level. Rung 3 in [memory-ladder.md](memory-ladder.md).

**W5. Other genres and 3D (parked).** A genre gets its own view profile once W1 works. 3D uses the same relations block plus camera visibility instead of a grid.

Order: W1 spec; then W1 retrofit, W2 and W3 in parallel; W4 after W1's done-when; W5 parked.

## 6. Model candidates

**Inkling 2 Mini** (Thinking Machines, 2026-11-20, Apache-2.0; looped MoE, 26.4B total, 3.4B active nominal; about 20 GB, a 4-bit GGUF fits 32 GB; llama.cpp, MLX, Ollama; tool calling). Fit: a local planner and local general player (free, small-model class), not System 1 (too much compute per decision at 4-10 Hz) and not the first fine-tune base. Test it as the autoplay planner, then as a tool-loop player. Needs the owner's OK for the download. Source: the Hugging Face blog post "inkling2mini" and the model card. Model budget rules: HANDOFF.md (not published) 4.6.
