# Adversarial review of the base-layer design (2026-11-30)

Review of `docs/base-layer-design.md` (draft 2, commit 537aa0c) for issue 6 (not published). One Sonnet reviewer looked for what breaks, contradicts itself or the code, or is overbuilt for a cheap-to-re-run rig. Reasons that only protect existing code or data were not allowed, and neither was "more complex" on its own. The orchestrating session then checked the top disputes against the doc and the code.

**Verdict tags.** **Confirmed**: the orchestrator checked the evidence and the dispute holds as written. **Plausible**: the evidence checks out, but the failure depends on something not yet built or not run.

**The answer in one line:** one real bug (a retry can still run twice, D7), two internal contradictions (D6 vs D10, and the G5 rule), three gaps that can skew experiment numbers (turn cap, mid-step deaths, rmcp ordering), and four places to build less (daemon threads, the step ID column, `measures`, review tables).

## Disputes, ranked

### 1. [high, confirmed] D7: a retry after a cancelled reply runs the step a second time

- **Doc says:** the step ID is `sha256(run_id, expected prior sequence, action)` (l.345). The expected prior sequence is the last receipt the connector *holds*, seen or not, and moves when a receipt arrives (l.349). Rule (c) then says a resend of the same action "has the same step ID and gets the saved receipt" (l.356).
- **Failure:** step A is sent at sequence 5 and commits as 6. The handler returns, so the connector now holds receipt 6 and its head is 6. The client cancels, so the player never saw it (the very case rule (c) exists for). The player resends A. The connector hashes `(run, 6, A)`, not `(run, 5, A)`. The lookup misses, the head matches, and A runs again as 7. A restarted connector reads head 6 from the store and does the same. The test `cancelled_then_same_action_applies_once` (l.913) cannot pass as specified. Only a reply lost between daemon and connector works, because there the head never moved.
- **Fix:** while the pending receipt is unseen, a step whose action equals the pending one is answered with the pending receipt (or hashed with the pending step's prior sequence). Simpler still, see dispute 3.
- **Checked:** l.345-356 and l.913 read together; nothing in the doc keeps the old prior on the unseen path.

### 2. [medium, confirmed] D6 vs D10: `status.json` is "advisory", yet the MLflow exporter trusts it as proof of a seal

- **Doc says:** nothing trusts `status.json` as a record, and only the commit hook relies on it (l.277, l.311). A crash between the database commit and the file write leaves it stale (l.311). But the exporter refuses unless `status.json` says `sealed` with a matching sha (l.487, C7).
- **Failure:** `unseal` commits in the database, then the file write fails. The stale file still says sealed with the old sha, and `records.jsonl` still matches it, so MLflow ingests numbers that can change. That is the exact case D10's second reason rules out (l.478).
- **Fix:** either the exporter reads the last `seal_events` row (one `sqlite3` query, no gate code), or the doc says MLflow relies on `status.json` and accepts the stale window.

### 3. [medium, confirmed] D7, §4: the step ID column repeats what `(run, sequence)` already says

- **Doc says:** a `step_id` sha column with `UNIQUE(run_id, step_id)`; "same ID, different text" is refused as a bug (l.346, l.800, test l.889).
- **Simplification:** `(run, prior sequence)` already names the step as `prior + 1`. Look up the step at `prior + 1` and compare the action text: equal returns the receipt, different is `run_changed` or `unseen_result`. Because the text is inside the hash, "same ID, different text" can only be a sha collision, so that branch and its test are dead. Dropping the column also takes it out of `steps.jsonl` (l.216) and removes the source of dispute 1.

### 4. [medium, confirmed] D6, G5: the new hook rule runs every frozen experiment's `pre` tests on every commit

- **Doc says:** if the workspace cannot be found, the hook runs the `pre` tests for every frozen experiment, and skips one only if it finds a `status.json` saying done (l.313, §6).
- **Failure:** `status.json` lives in the experiment directory under the workspace (D14), the thing that could not be found, so the skip can never fire there. Every experiment's `pre` tests then run on each commit that touches `scripts/stage_c/` or `reports/`. The list only grows, against a hook budget of "a few seconds" (`docs/study-gates.md`, G5). Old experiments' `pre` tests also run against today's code, so a rename (D13, `study.py` to `experiment.py`) can block unrelated commits. A wiped directory, which the stakes call normal, has the same effect.
- **Fix:** run `pre` only for experiments whose `reports/<x>/` files are staged, and keep the gates spec's rule that a missing directory passes. G2 runs the same checks before the next run anyway, so the hook is only an early warning.

### 5. [medium, plausible] D3, D1: the turn cap can cut a note arm short, so the step budget doesn't equalise arms

- **Doc says:** the harness enforces the step budget; a run that ends another way (turn limit) is closed `closed_by_harness` (l.170); `verify` checks steps over the budget only (C6).
- **Failure:** the relay still caps the child at `ACTS + 15` turns (`scripts/stage_c/relay.sh:221`). With `look`, `help`, `note` and `notes` as separate tool calls, an arm with free notes spends turns on notes and hits the turn cap with fewer steps than a no-notes arm. The shortfall lands in steps, deaths and exposure, and it tracks the treatment.
- **Fix:** make the turn cap clearly non-binding in the launcher profile, or have `verify` flag any `closed_by_harness` run below its budget. Plausible because the MCP launcher's turn limit isn't settled yet.

### 6. [medium, plausible] D3, D4: no rule for a death that falls in the middle of a step

- **Doc says:** episodes split at the death tick (l.158-161); `run_counts` gives steps per episode and `first_death_step` (l.201-205).
- **Problem:** a step is a `;` batch, so one step can contain the death tick and continue past it. `Run::step_until` stops early only on an `until` match, not on a death (`src/run.rs:402-404`). Which episode owns that step, and so per-episode steps and steps to first death (today's measure, F3), is unwritten. The example's tidy split hides the choice.
- **Fix:** one sentence: a step belongs to the episode in which it starts (or ends), and `first_death_step` follows the same rule. Plausible because the adapter might stop a batch on death; not checked.

### 7. [medium, confirmed] D9, D7: the daemon's reader thread and in-flight table are overbuilt

- **Doc says:** one thread reads requests, one owns the engine, plus an in-flight table so a duplicate ID waits and a different step gets `step_busy` (l.347, l.451, C2, C3).
- **Simplification:** the connector already serialises its own calls and answers busy with `try_lock` (`src/player.rs:276-282`). The run lock means one connector per run. The nested timeouts (l.389) mean the connector waits out a step. A serial daemon then only makes a restarted connector's lookup wait until the step ends, which is harmless. Keep the step-deadline watcher (a new thread; the existing `watchdog` in `src/daemon.rs:279` is an idle timer, not a deadline) and drop the reader thread, the in-flight table and two tests.
- **Note:** the reviewer said the deadline watcher already exists; it doesn't, only the idle watchdog does.

### 8. [medium, confirmed by reading] D4: `measures` is unspecified and has no user yet

- **Doc says:** a pre-registered measure is added to the run store, listed in the manifest, covered by the binary pin, and lands in `measures` (l.215).
- **Problem:** `run_counts(run_id)` takes no measure names (l.198), so the manifest-to-binary hand-off is missing. Every new measure is a Rust change and a new binary pin. The example is `{}` and §9 pre-registers none.
- **Fix:** drop `measures` for now. Add a field to `run_counts` when a plan needs it; exploratory reads already go through the run reader and cite `run_sha256` (l.225).

### 9. [medium-low, confirmed] D7(c): a cancellation can be processed after the next call has already run

- **Doc says:** a receipt counts as seen when the next call arrives and no cancellation has named it (l.353).
- **Problem:** rmcp 3.12.0 runs each request handler and each notification handler as its own spawned task (`rmcp-3.12.0/src/service.rs:1672`, `:1786`). A cancellation sent just before the next call can be handled after it, so a different action runs on a state the player didn't see. The window is small. `late_cancel_marks_unseen` doesn't test this ordering.
- **Fix:** the next call yields once before reading the flag, or both go through one channel; or accept it and list it in §8.

### 10. [medium-low, confirmed by reading] D12: three review tables built before anything reads them

- **Doc says:** `reviews`, `review_evidence`, `findings` go into the schema now with tests (§4, C8). Yet §9 says the next experiment needs no review, and l.623 waits for "a named reader".
- **Fix:** keep D12 as the agreed shape on paper and build it when the judge or note judge moves off files.

### 11. [low] D11: "the plug-in never sees the database" holds only for the environment

The harness hands the plug-in ready-made command lines bound to the run and notebook (l.562); they carry those paths, and the test checks only the environment (l.957). Also, `plugins/README.md:3` runs plug-ins in the run directory, while D11 uses an empty scratch directory and still calls it the existing convention. Fix: say the boundary is by convention, not a sandbox.

### 12. [low] D10: one MLflow experiment per seal piles up, and the store path needs a workspace

Each re-seal makes a new MLflow experiment `<id>@<sha12>` that is never deleted (l.493, l.520), and the default store is under the workspace while C7 wants "no workspace set" (l.987). One MLflow experiment per ID with the sha as a tag does the same job; state that the store path is always an argument.

## Checked and holds

- F1, F2, F5, F6, F7, F9, F13, F14 match the code at the cited lines.
- D9 item 6: `socket_path` hashes with `DefaultHasher`, which isn't stable across Rust versions (`src/daemon.rs:128-134`).
- D7(c): rmcp drops a reply whose request was cancelled (`service.rs:1571-1573`) and forwards `on_cancelled`; the [exists] tag is right.
- The spec-only functions are absent from `study.py`, as the doc says.
- D3's order of checks (receipt lookup before the closed check) agrees with D7(b).
- No "protects existing" reason decides a recommendation in D1-D16.

## For the owner session (issue 7)

Disputes 1, 2 and 4 need a fix in the design before building. Disputes 3, 7, 8 and 10 are "build less" choices for the owner. Disputes 5 and 6 are one-sentence rules that the next experiment's plan depends on.
