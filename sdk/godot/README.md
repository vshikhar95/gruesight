# gruesight Godot 4 SDK

A minimal GDScript 4 SDK (`sdk/godot/gruesight.gd`) and launcher (`sdk/godot/run.sh`) for driving a Godot 4 game over the `gruesight/1` stdio JSON-lines protocol without editing the game's own code or `project.godot`.

Self-tests: `godot --headless --no-header --script sdk/godot/test.gd` (or `cargo test --test sdk_godot`).

| file | what |
|---|---|
| `gruesight.gd` | `SceneTree` base class: stdio JSON-lines loop, button edges, optional tween settling, canonical `path=value` state dump, SHA-256 hash, provenance helpers |
| `run.sh` | POSIX wrapper that isolates `HOME` / `XDG_*` (`user://` saves) and filters Godot stdout by a per-process wire tag (`GRUESIGHT_WIRE_TAG`) so game `print()` calls and Godot banners go to stderr |
| `examples/counter/` | Minimal runnable Godot 4 adapter example (`adapter.gd` + `project.godot`) |
| `test.gd` | Self-tests for canonical hashing, provenance helpers, and integer validation |

## A minimal adapter

Vendor `gruesight.gd` and `run.sh` into your game (for example under `gruesight/`). Two wiring styles are supported:

1. **Projects with `[autoload]` singletons (recommended for real games):** Keep your adapter as a plain `extends RefCounted` script implementing `bind_sdk(tree)`, `hello()`, `reset_game(...)`, `step_tick(...)`, `observe(...)`, and `snapshot()`. Launch `gruesight.gd` as `--script` with `GRUESIGHT_ADAPTER=res://gruesight/adapter.gd`. Because `gruesight.gd` references no game `class_name`s at parse time, Godot finishes registering all `[autoload]` singletons before `_initialize()` loads your adapter.
2. **Tiny standalone scripts without autoloads:** Subclass `gruesight.gd` directly (`extends "gruesight.gd"`), as in `examples/counter/adapter.gd`.

```gdscript
# Direct subclass form (no autoloads)
extends "gruesight.gd"

func hello() -> Dictionary:
	return {
		"game": "mygame",
		"game_version": "0.1.0",
		"tick_rate": 60,
		"screen": {"w": 320, "h": 180},
		"buttons": ["left", "right", "jump"],
		"event_kinds": [{"kind": "scored", "description": "player scored"}],
		"starts": ["default"],
	}

func reset_game(seed_val: int, _start: String, _settings: Dictionary) -> void:
	seed(seed_val)
	# Instantiate your scene onto `root` (autoloads from project.godot are already loaded).

func step_tick(held: Array[String], previous_held: Array[String]) -> void:
	# Drive one logic tick; call emit("scored", {"points": 1}) when events occur.
	pass

func observe(mode: String) -> Variant:
	return {"lines": [line_game("Score: 0")]}

func snapshot() -> Variant:
	return {"score": 0}
```

Point `gruesight.toml` at your launcher (`run.sh` directly, or a thin `launch.sh` setting `GRUESIGHT_ADAPTER` and running `prepare.sh` on demand):

```toml
adapter = ["sh", "gruesight/launch.sh"]
prepare = ["sh", "gruesight/prepare.sh"]   # optional: builds gitignored .godot/ in a temp copy via `godot --import`
```

## Real-time vs turn-based (tweened) games

- **Real-time games:** Leave `is_settled()` at its default (`true`). Each Gruesight tick advances exactly one Godot `--fixed-fps` frame.
- **Turn-based games with tweens / animations:** Override `is_settled() -> bool` to return `false` while gameplay tweens, `AnimationPlayer`s, or turn timers are running (and `settle_on_reset() -> bool` if opening animations run at tick 0). The SDK pumps deterministic `--fixed-fps` frames inside each tick until `is_settled()` returns `true` (bounded by `max_settle_frames()`, default 600), then calls `after_tick_settled()`. Because `held` / `previous` edges persist across requests and zero frames run during `perceive` or `state_hash`, steps remain split-invariant.

## Determinism checklist for Godot 4

1. **Seed both RNGs:** Seed Godot's global RNG (`seed(seed_val)`) and every `RandomNumberGenerator` instance (including autoloads). Include readable `rng.seed` and `rng.state` (as strings to preserve 64-bit precision) in `snapshot()`.
2. **Isolate `user://`:** Always launch via `run.sh` (or set a fresh temp `HOME`/`XDG_DATA_HOME`) so `SaveGame` resources and Godot editor/app settings never leak between processes.
3. **Import cache:** `.godot/` is normally gitignored; run `godot --headless --no-header --import` in `prepare` so pinned snapshots always have imported assets and global `class_name` caches.
4. **Frame rendering:** `--headless` disables `RenderingServer` completely. For `[renderer] frames`, launch a separate non-headless Godot pass (`--audio-driver Dummy --fixed-fps 60 --rendering-driver opengl3`, or under `xvfb-run` on headless Linux) that replays `inputs.jsonl`, verifies `hashes.jsonl`, and writes `root.get_texture().get_image().save_png(...)`.
