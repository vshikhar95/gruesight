# Pinning gotchas

Part of [the adapter skill](../SKILL.md), section 6.

- `header.build` records the adapter, renderer and prepare argv at run creation, and pinned runs replay with the recorded argv, so editing `gruesight.toml` later does not change old runs. Code outside the game repo stays unpinned, which is why the SDK is copied into the game (`adapter fetch` does it).
- **Renderers** (`[renderer] frames = [...]`, optional `audio`; `log = true` appends `--log <file>`, and a last log line containing `FAILED` fails the call) run from the pinned snapshot with cwd = its workdir, not the live tree. Invocation: `<run_dir> <ticks csv> [--sheet] [--log f]`; write `<run>/frames/<tick>.png` (and `sheet.png` with `--sheet`). A C engine with a software renderer can save PNGs from the same binary in a `--frames` mode (replay the run's inputs, `SDL_RenderReadPixels` after each tick's draw, about 150 lines). Verify each tick against `hashes.jsonl` while replaying and print `FAILED` on a mismatch, so a renderer that drifts from the adapter fails loudly.
- Gitignored, LFS and generated files are not in a snapshot. `new` fails if an adapter or renderer argv path that exists live is missing from the snapshot, and warns about ignored files beside the adapter. Check with `git check-ignore -v`.
- Generated inputs: a top-level `prepare = ["cmd", "args"]` in `gruesight.toml` runs once per snapshot after extraction (cwd = snapshot workdir). Alternatively convert on demand inside the adapter (Hawkthorne's `tmx_to_lua.py`).
- The adapter may sit outside the game's `workdir` (`adapter = ["luajit", "../gruesight/adapter.lua"]`, `workdir = "src"`), but the config's `workdir` is ignored for pinned runs and the prefix is used. Paths must resolve in the snapshot.
- Cache grows by one snapshot per commit; `gruesight cache list`, `gruesight cache prune --keep 3`.
- Game outside git: the live tree is used and nothing is pinned.
- `replay --against-head` reports a mismatch after any dump-field change, so it is no regression baseline across dump changes; compare events instead.
