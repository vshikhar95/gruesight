---
description: Audit an existing playtrace adapter against the done criteria and print a pass/fail table
argument-hint: <game path>
---

Game directory: $ARGUMENTS (if empty, ask).

Load the `playtrace:write-playtrace-adapter` skill ([SKILL.md](../skills/write-playtrace-adapter/SKILL.md)) and audit the adapter there against its section 9 (done criteria). Read that section first; if it asks for something no row below covers, add a row.

This is an audit: change no file in the game repo or the adapter, and fix nothing. New runs under the runs directory are the only output besides the table. Run everything again; evidence quoted in the notes does not count. Run from a clean tree (`git status --porcelain` empty), and use your own session's scratch directory for logs.

| # | Row | Evidence |
|---|---|---|
| 1 | Lint | `playtrace lint <game>`: 0 failed |
| 2 | Stress | `playtrace lint --stress <game>`: 0 failed |
| 3 | Edge-case probes | `playtrace lint --probes <game>`: 0 failed |
| 4 | Layout | `layout` declared, or its absence and the skipped checks stated in the notes |
| 5 | Replay | at least 3 runs (one scripted, one agent-played, one with a single step of 600+ ticks), each `ok` 3 separate times |
| 6 | Pure observation | same inputs with and without a `look` after every step give the same final `playtrace act <run> hash` |
| 7 | RNG | RNG state appears in `state_dump`, or the notes say why not |
| 8 | Checks | `playtrace check <run>`: every finding fixed or explained, with its `[checks]` change; skipped checks listed |
| 9 | Blind play | 3 held-out runs, at least 2 reach the goal, judged as in [blind-play.md](../skills/write-playtrace-adapter/references/blind-play.md). Goal, event and command limit come from notes section 6 (missing: NOT RUN). Use seeds that neither the notes nor the runs directory has used, and print them under the table so the author can record them |
| 10 | Notes | `PLAYTRACE_NOTES.md` has sections 1-8; section 5 names the adapter, SDK and core commits; every item in section 7 has a reason and what would unblock it |
| 11 | Self-contained | adapter, SDK copy and `playtrace.toml` committed in the game tree (a fetched game: `adapter fetch` did; elsewhere note the SDK's source commit); no path into the playtrace checkout; `git check-ignore -v` silent for every adapter file |
| 12 | Additive only | `git log --full-diff --name-status --format='%h %s' -- <adapter paths>`: every commit that touched an adapter file touches only adapter files (`adapter fetch` guarantees this for `adapters/<game>/`; for a hand-kept game a `.gitignore` entry is excepted); no game file was edited for the adapter in other commits either; no game code copied into adapter files |

Print one table: `# | Row | PASS, FAIL or NOT RUN | what you saw` (command output or file:line, one line each). NOT RUN needs its reason and is not a pass. End with `Overall: PASS` only if every row passed, else `Overall: FAIL` and the failing row numbers.
