# Codex's branch vs our build: the strongest combined version

2026-11-30. This compares `codex/agent-game-evals` at ee49343 with main (2f6c321) plus Fable's base layer (`claude/base-layer-exp` at aaab277, still in progress). A four-lens review (experiment design, harness/merge, why-auditor, prior art) was applied.

## The answer

Keep Codex's three edge pieces on top of Fable's base layer:
- the JS SDK with `init-js`
- `playtrace score`
- the practice experiment, as a labelled demonstration

Both builds still miss the second criterion: nobody has recorded a fresh agent finishing a game that wasn't built alongside the harness. Closing that gap is Fable's unbuilt Phase 2 (the MCP player tools) plus a well-defined acceptance run (below).

How far the fit is tested: I trial-merged the branches. After three small changes, Codex's integration test passes (3 of 3) and the archived runs still replay. The full practice loop has not been run on the merged tree.

## Which pieces serve which criterion

| Piece | Serves | Without it |
| --- | --- | --- |
| Codex JS SDK + `init-js` | A | Each JS game re-implements the protocol, button edges and state hashing. |
| Codex `score` | C | There is no replay-verified goal scorer anywhere. Fable's layer has none. |
| Codex practice runner | C (planner/executor, learning) | There is no matched planner/executor comparison anywhere. Fable's layer has no such arms. |
| Fable daemon step protocol (one call = one step, deadline, lost-reply handling) | B | An MCP agent can double-step or lose a step when Claude Code times out a tool call (`docs/base-layer-checks.md`, check 1). Codex's blind run used the CLI `act`, which never meets this. |
| Fable run store, run lock, `run_sha256` export | C | Concurrent writers can corrupt a run directory. A cited run has no single hash. |
| Fable Phase 2 MCP tools (`step`/`look`/`help`), not built | B | The agent keeps the old `act` tool with its `result_lost` text. |
| Fable freeze/seal, claim tags, dress rehearsal, balanced order | none of A/B/C directly | These serve sealed, preregistered claims like the memory study. Their cost is already paid. None of the three criteria needs more of them, so Fable's remaining hours should go to 1.6, Phase 2 and 4.1. |

## Scorecard

| Criterion | Status after combining | Evidence | Still missing |
| --- | --- | --- | --- |
| **A. New game, little adapter code** | Likely met for JS games. | I counted the adapter at 18 lines (template) and 23 (Signal Crossing), on a 101-line SDK. The adapter protocol is unchanged by the base layer. One new assumption: declare standard `fail`/`success` events, or the run counts as one episode. | The only game is one built *with* the SDK. Port an existing game, such as the owner's own game if it runs headless in JS, and count lines. This is the weakest evidence of the three. |
| **B. A fresh agent finishes using human view and controls** | Not met. | One blind, strict run of Signal Crossing finished in 32 ticks with 0 falls and replay-verified. The trace shows `act`-only button inputs. Who played is not recorded: the archive has no prompt, transcript or model. | Phase 2 tools, the player record, and the acceptance run defined below. |
| **C. Reproduce a score, compare strategies on matched attempts** | Reproducing a score: met. Comparing strategies: demonstrated, not established. | From a fresh checkout, re-scoring every archived attempt matched: 55 of 55. Pairing is real at the checkpoint (same parent run, checkpoint hash, budget and planner hash). Each held-out cell is n=2 layouts of one game with one integer parameter. That is a demonstration with no inference possible. The Qwen planner's sampling settings weren't recorded, so planner variance isn't measured. | Results files that can't be edited after the fact (see practice). More independent levels and repeated model calls before any ranking. |

## What was checked

Per the spot-check rule, I checked only claims that carry the conclusion and could plausibly break. The rest is Codex's own report.

- **Fresh checkout at ee49343.** The archive SHA-256 matches. Both README `score` commands ran. The script re-scoring the 55 attempts asserted found = compared = 55, and all matched.
- **Trial merge onto Fable's branch** (scratch worktree, never committed).
  - Textually, one `mod` line conflicts in `src/main.rs`. Three behaviour changes were needed:
    1. `score.rs` imported `run::lock`, which moved to `store::lock`. I dropped the lock.
    2. `step N` inputs became `hold <button>... <ticks>` / `wait <ticks>` in `tests/controller_practice.rs`, `tests/cache.rs` and `plan.toml`'s prefix.
    3. `quit` is now sent on its own.
  - `controller_practice` then passed 3 of 3. It covers init-js, lint, new, act, default-path fork and score on the store.
  - The portable archive, whose run directories have no `run.id`, still replays on the merged binary.
  - The cache test's one failure was the same `step` grammar.
- **Not run:** the full `practice.py` loop on the merged tree. It needs a committed game build, and the commit hook blocked even a scratch commit because of the main repo's untracked `phase0-data/` and `.claude/skills/`.

## The combined version

1. **Keep from Codex.**
   - The JS SDK and `init-js`.
   - `score.rs`.
   - The autoplay planner fields `review_after_ticks` and `controller_instructions`.
   - The snapshot-cache fix `ab02153`. It doesn't interact with Fable's code, since Fable didn't touch `pin.rs` and its build id doesn't use the cache key.
2. **Adapt Codex to the base layer.**
   - **Score reads without a lock**, like Fable's own `replay`, `project` and `check`. Taking the store lock would fail against a live daemon, which holds it for its whole life. Score should only read closed runs, or read through `playtrace export`. On an open run, a whole-file projection rebuild can land between reads, which leaves a mixed view. Fable records this as a known limit in `docs/base-layer-design.md` §12. The cheap guard: refuse unless the trace's last tick equals the verified ticks.
   - **Grammar.** Codex's inputs move to `hold`/`wait`. Both forms say "hold these buttons for N ticks", so nothing is lost. Fable's is kept because it's the grammar the MCP tools will expose. `quit` goes on its own.
   - **Three tests the merge needs,** because the auto-merge could hide these:
     - fork with `--out` *outside* the runs dir, then `act` and `autoplay` on the fork, asserting the same workspace and the parent link;
     - autoplay with a planner that sets `review_after_ticks` under a step budget, asserting score's `planner_calls` equals the stored goal rows. The original worry, that a budget close drops a goal row, is ruled out per the 2026-12-01 update below. The test still pins the count;
     - score on a `close_failed` run, to pin the `adapter_error` string.
3. **Practice stays a standalone script, labelled a demonstration.** Fable's "exploratory" manifests are refused by `analyse` and never count as a result, so running practice there wouldn't make it citable either. The rule I'm applying: build no new framework until it's needed. The ledger already exists, so that cost is paid. Teaching it a multi-stage train → validate → promote → test freeze is new design. Two cheap changes make practice auditable without the ledger:
   - `results.json` embeds the hash of `promotion.json` and of the final run set, and the report cites one top-level hash. Today the freeze and results are plain files that can be edited after the fact.
   - `freeze.json` records the Node version, the adapter tree hash, the model digest from `ollama show` (not the user-typed tag) and the sampling settings.
   - Fold practice into the ledger when a practice result is first cited as evidence for a claim.
4. **Criterion B.** This is the real gap.
   - **Player record, written by the daemon, not by the agent.** It holds:
     - the player kind (autoplay plugin or MCP agent);
     - the MCP client name and version from the `initialize` handshake;
     - the hash of the prompt or config the launcher injected;
     - the model id where the harness launches the model;
     - a tool-surface hash;
     - the transcript path and hash.

     An external agent's model can't be derived, only declared by the launcher, so label it "launcher-declared".
   - **Acceptance run:**
     - *held-out* means a game not authored with or iterated against any agent. An unseen seed of Signal Crossing doesn't count, because its HUD was revised after model failures.
     - *fresh* means a new session in an empty directory with no repo access and no notebook, with the prompt hash recorded.
     - *observable* means exactly the strict-mode view, with buttons matching the human's controls.
     - *pass* means the goal event within a stated tick budget on at least k of n attempts, each replay-verified by `score`. Fix k, n and the budget before the run.
5. **Merge order.** Fable's branch lands first, then Codex's branch is rebased with the changes above. If the cache bug blocks runs before Fable lands, cherry-pick `ab02153` to main alone.
6. **Proposed, not checked:** having Fable's `analyse` call `score` for goal metrics. Its interface hasn't been read for this.

## Prior art (checked, nothing replaces these pieces)

Nothing found does state-hash replay, fork-at-tick and human-view observation together:
- **Godot RL Agents and Unity ML-Agents** are engine-specific RL bridges with no state hash or fork.
- **Gymnasium** has the same reset/step shape. Consider its *terminated/truncated* words for the `fail`/`success` episode rule.
- **Inspect AI's log format and viewer** could be borrowed for browsing and analysing runs, perhaps with an Inspect scorer wrapping `playtrace score`. That's optional and later.
- **Delegation metric.** No planner/executor benchmark found defines one. Calls per 100 ticks plus progress between calls looks new, so cite arXiv 2606.20014 as the nearest comparison.

## Update 2026-12-01 (from the base-layer session, reported, not re-checked here)

- **Branch moved.** `claude/base-layer-exp` is now 90 commits ahead of main, past 5ebd4d7. On that commit `make test` is reported green (605 Rust, 328 Python, 13 relay cases) and lint is clean.
- **Structural changes.** The step command language moved to `src/command.rs`, the daemon to `src/daemon/`, plus new `src/workspace.rs` and `src/import.rs`. The `main.rs` conflict above will look different.
- **Unchanged.** The grammar points still hold: `step N` is rejected, `quit` can't be chained with inputs, and the run lock is still in `src/store/lock.rs`.
- **Goal rows.** A goal or decision row commits in the same transaction as the step it precedes, including the step that spends the budget. It's reported verified by reproduction (budgets 1 to 4, database counts matching the trace). Rows are lost only when that step itself fails, and then the command errors and says how many were dropped. So score counting goal rows on a closed run is safe.
- **Projection race.** Whole-file rebuilds happen only at acquire, recovery, after a failed call and after a budget close. Normal steps append in place. Live-run readers (replay, leak-check, project, recap) cross-check the files and refuse a mixed view. `check` on an open run can miss the newest step. The relay checks a closed export, so experiments aren't exposed.
- **Further reading.** The decision record is `docs/base-layer-rulings.md` and the operator walkthrough is `docs/experiment-howto.md`, both on the branch.

## Open questions

- Who or what played Codex's blind run? Ask Codex for the transcript and model.
- Which existing game should test criterion A?

## Merged (2026-12-01)

`codex/agent-game-evals` is merged onto the base layer (commit `795bf08`). Nothing from the Codex branch was left out.

- **Landed:** the JavaScript SDK and `init-js`, `playtrace score`, the planner fields `review_after_ticks` and `controller_instructions`, the snapshot-cache fix, and the practice experiment as a standalone script outside the experiment ledger.
- **Adapted:** `score` is read-only and takes no lock. `Until::matches_data` is in `src/command.rs`. Inputs use `hold`/`wait`, with `quit` on its own. `pytest` now also collects `experiments/controller-practice`.
- **No extra open-run guard in `score`:** its replay already refuses a trace whose `act` rows do not cover exactly the verified ticks.
- **Tests:** the three tests listed under "The combined version" are added. `make test`: 610 Rust (1 ignored), 332 Python, 14 relay cases. `make lint` is clean.
- **Practice loop:** the offline (scripted, no model) `practice.py` run completed on the merged, committed tree with 20 replay-verified attempts. The local-model proposer was not run.
- **Archive check:** all 311 files in `replays.tar.gz` and the new text files were scanned for home paths, email addresses, session ids and keys. None found.

Still not done from this document: the extra hashes in `results.json` and `freeze.json`, the daemon-written player record, and the acceptance run for criterion B.

Two limits noticed during the merge:

- `score` is not refused to a player role, like `replay` and `project`. A player with a shell can learn the tick of a goal event.
- A fork made with `--out` outside the runs folder needs `--game` on later `act` and `autoplay` calls, and the "continue with" line that `fork` prints omits it. This is base-layer behaviour, unchanged.
