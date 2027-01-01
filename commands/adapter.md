---
description: Write a gruesight adapter for the game at a path
argument-hint: <game path>
---

Game directory: $ARGUMENTS

Use the `gruesight:write-gruesight-adapter` skill ([SKILL.md](../skills/write-gruesight-adapter/SKILL.md)) and follow it for that game, from the separability assessment to the done criteria.

If no path was given, ask for one. If the game already has a `GRUESIGHT_NOTES.md`, say so and offer `/gruesight:validate` (audit it) or `/gruesight:refine` (work its open items) instead of starting over.
