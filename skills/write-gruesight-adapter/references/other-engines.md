# Engines and languages without an SDK

Part of [the adapter skill](../SKILL.md). Use this for anything the Lua, C and JavaScript SDKs do not cover. Not proven: none of the adapters behind this skill went this way, so treat it as a checklist and record what you learn.

## Shape of the adapter

A process of your own that speaks [the protocol](../../../PROTOCOL.md): read one JSON request per line on stdin, write one reply per line on stdout, flush after each. A request is `{"id": 1, "op": "step", ...}`; a reply is `{"id": 1, "ok": {...}}` or `{"id": 1, "error": {"code": "bad_request", "message": "..."}}`. Payload shapes are in `schema/` and SKILL.md section 3.

- Use your language's JSON library. Never build or parse JSON by hand.
- **Stdout is the wire.** Engines print banners and warnings there, and one stray line fails `hello`. If you cannot move all engine output to stderr from inside the process, make the adapter a small host program that starts the engine as a child, talks to it over a local pipe or socket, and sends the engine's own output to stderr.
- **State hash:** any stable digest (SHA-256 is fine) of the `state_dump` text. Build that text yourself in a fixed field order; the core treats the hash as opaque.
- **Events:** the engine's own signals, delegates or callbacks, connected from your new files; otherwise compare a small observation after every frame (SKILL.md section 7).
- **Entry point:** prefer launching a new script or main class of yours over changing the project's configuration (Godot, for example, can run a script of yours as the main loop with `--script`). Editing a project file breaks the additive rule.

## Go / no-go when the engine owns the loop

Answer each with a throwaway experiment before writing the adapter.

| Question | How to test it | If it fails |
|---|---|---|
| Can you advance exactly one logic frame when asked? | pause the loop or take it over; count physics ticks after 1 and after 100 requests | no-go |
| Is it fast enough? | headless, step 600 s of game time in one request; `lint --probes` allows 300 s | needs a faster headless mode |
| Do two processes agree? | same seed and inputs for a few thousand frames, compare dumps | find the clock, RNG or ordering it depends on; otherwise no-go |
| Does gameplay depend on frame time, timers, animations or tweens? | read where they are advanced | they must run on the logic tick, set from the adapter, not on rendered frames or wall time |
| Does anything wait for audio? | grep for "finished" callbacks on sounds | give sounds a length in ticks |
| Can you seed every RNG the game uses? | include global and per-object generators | replace or seed each; hash its state if you can read it |
| Where do saves and settings go? | find the user-data directory | point it at a private temporary directory |
| Is anything generated and gitignored (import or asset cache, compiled scripts)? | `git check-ignore`, then run from a fresh clone | build it in `prepare` ([pinning.md](pinning.md)) |

State you cannot read (a physics solver's internal caches, for instance) is not by itself a no-go: hash everything observable that it drives (positions, velocities, timers), require `lint --stress` and cross-process replay to agree, and list it under Not covered in the notes. If they do not agree, it is a no-go.
