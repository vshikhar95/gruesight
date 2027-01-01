---
description: Improve an existing gruesight adapter by working its "Not covered" list and blind-run stall points
argument-hint: <game path>
---

Game directory: $ARGUMENTS (if empty, ask).

Load the `gruesight:write-gruesight-adapter` skill ([SKILL.md](../skills/write-gruesight-adapter/SKILL.md)) and improve the adapter there by its rules; `references/` paths below are inside that skill's folder. The work list comes from the game's `GRUESIGHT_NOTES.md`: section 7 (Not covered or unverified) and the stall points in section 6 (Blind play). If there is no notes file, stop and offer `/gruesight:adapter`.

**Never remove behaviour.** Before changing anything, save a baseline: the `hello` payload (buttons, event kinds, capabilities, starts, settings, hints), a sample `perceive` in each mode and the `state_dump` field names. Talk to the adapter directly, from its working directory, using the `adapter` argv in `gruesight.toml` and a start and the default settings from `hello`:

```bash
printf '%s\n' '{"id":1,"op":"hello"}' '{"id":2,"op":"reset","seed":1,"start":"<start>","settings":{}}' '{"id":3,"op":"perceive","mode":"blind"}' '{"id":4,"op":"state_dump"}' '{"id":5,"op":"quit"}' | <adapter argv> > <scratch file>
```

Afterwards each of those is still there. Adding is fine, and so is correcting something shown to be wrong; say which. If an item can only be closed by taking something away, leave it open and report that.

1. List the open items with what each would give a player or a check, and take the most useful first. Items that need a game edit or copied game code stay blocked.
2. One item at a time: reproduce it, fix it, commit, re-run `gruesight lint`, `lint --stress` and `lint --probes`, then record a new run and `replay` it. Plain `replay` of an older run uses that run's old commit and proves nothing about your change; `replay --against-head` on an older run does (after a change to the state dump it reports a mismatch, so compare events then).
3. Do not open held-out runs. Only bring-up runs, and failed held-out runs already released as bring-up runs, are evidence for a fix.
4. At the end, run a new held-out set with unused seeds (as in [blind-play.md](../skills/write-gruesight-adapter/references/blind-play.md)).
5. Update the notes: move closed items into section 4 or 6 with the commit; keep the rest in section 7 with their reason and what would unblock them.

Report what closed, what is still open and why, and the held-out result.
