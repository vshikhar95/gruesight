---
description: Write a playtrace adapter for the game at a path
argument-hint: <game path>
---

Game directory: $ARGUMENTS

Use the `playtrace:write-playtrace-adapter` skill ([SKILL.md](../skills/write-playtrace-adapter/SKILL.md)) and follow it for that game, from the separability assessment to the done criteria.

If no path was given, ask for one. If the game already has a `PLAYTRACE_NOTES.md`, say so and offer `/playtrace:validate` (audit it) or `/playtrace:refine` (work its open items) instead of starting over.
