# gruesight.h: a C kit for gruesight adapters

One header, C99, libc only (plus POSIX `unistd.h`/`fcntl.h` for `dup2`). Tested with Apple clang on macOS; gcc on Linux uses the same code paths but was not run here. In one `.c` file `#define GRUESIGHT_IMPLEMENTATION` before including it; everywhere else just include it. Keep that file free of feature-test macros such as `_POSIX_C_SOURCE`, or your game's own headers may lose declarations on macOS.

```sh
cc -std=c99 -Wall -Wextra -I sdk/c sdk/c/examples/counter.c -o counter     # gruesight.toml: adapter = ["./counter"]
cc -std=c99 -Wall -Wextra -I sdk/c sdk/c/test.c -o test && ./test          # unit tests; cargo test --test sdk_c runs them all
```

The parser is hand-written (about 200 lines, strict, covered by 100+ unit checks including dozens of malformed inputs) rather than a vendored cJSON: requests are tiny and fixed in shape, and strictness is the point (a request that is not valid JSON must become `bad_request` with a null id). It has no dependencies and does not call `setlocale`; do not call `setlocale(LC_ALL, "")` in an adapter, because `strtod` would then misread `0.5` in some locales (the writer forces `.` itself).

## A minimal adapter

`examples/counter.c` is the whole walkthrough (about 100 lines): fill a `gs_ops`, call `gs_protect_stdout()` first, then `gs_run`.

```c
#define GRUESIGHT_IMPLEMENTATION
#include "gruesight.h"

static int on_step(void *g, const gs_val *req, gs_w *w) {
    int64_t frames; unsigned held;
    if (!gs_get_int(req, "frames", &frames) || frames < 1) return gs_error(w, GS_BAD_REQUEST, "frames must be an integer >= 1");
    if (gs_buttons_mask(gs_get(req, "buttons"), BUTTONS, NBUTTONS, &held) < 0) return gs_error(w, GS_BAD_REQUEST, "unknown button");
    ... simulate, then write the payload ...
    gs_w_begin_object(w); gs_w_kint(w, "tick", tick); gs_w_key(w, "events"); gs_w_begin_array(w); gs_w_end_array(w); gs_w_end_object(w);
    return gs_ok(w);
}
int main(void) {
    gs_ops ops = {0}; ops.hello = ...; ops.reset = ...; ops.step = on_step; ops.perceive = ...; ops.dump = on_dump;
    gs_protect_stdout();           /* before the game or SDL initialize */
    return gs_run(&ops, &game);
}
```

Each callback writes **one JSON value** (the `ok` payload) into `w` and returns `gs_ok(w)`, or returns `gs_error(w, code, "printf-style %s", ...)`. The loop adds `{"id":N,"ok":...}`, so you never touch ids. A callback that returns 0 without writing a payload, or leaves an object open, becomes an `internal` error instead of corrupting the stream. Callbacks:

| `gs_ops` field | op | notes |
|---|---|---|
| `hello(game, w)` | `hello` | write the Hello object |
| `reset(game, req, w)` | `reset` | `{tick: 0, events?}`; read `seed`, `start`, `settings` from `req` |
| `step(game, req, w)` | `step` | `{tick, events}` |
| `perceive(game, req, w)` | `perceive` | Perception; `req.mode` is `blind` or `assisted` |
| `dump(game, d, &tick)` | `state_hash`, `state_dump` | fill `d` with `gs_dump_field_*`; the same text is hashed and returned. List `"state_dump"` in `hello.capabilities` |
| `state_hash(game, w)` | `state_hash` | optional override when you hash raw struct bytes and want to keep your existing hashes |
| `layout(game, w)` | `layout` | optional; NULL answers `unsupported` |

The loop answers an unknown op with `unknown_op`, a NULL callback with `unsupported`, an unparseable line (or a line without an integer `id`) with `bad_request` and `"id": null`, answers `quit` with `{}` and returns 0, returns 0 at EOF, and writes every response with one `write(2)`, so nothing sits in a stdio buffer. It returns 1 only if the protocol pipe itself fails.

## Encoding rules, as the API

| rule (PROTOCOL.md) | in the header |
|---|---|
| integers are JSON integers (`30`, never `30.0`) | `gs_w_int(int64)` only ever prints integers; `gs_w_num(double)` prints `%.17g` (so a double `2.0` prints `2`: use `gs_w_int` for every integer field) |
| non-finite numbers have no JSON form | `gs_w_num` writes `null` for NaN and infinity |
| the core rejects a float where it wants an integer | on input, `gs_is_int` / `gs_get_int` are true only for an integer literal (`30`, not `30.0` or `3e1`); `gs_as_int(v, dflt)` returns `dflt` for anything else, so check with `gs_get_int` to answer `bad_request` |
| empty list or object may be `[]` or `{}` | `begin_array`+`end_array` writes `[]`, `begin_object`+`end_object` writes `{}`, nothing else to remember |
| optional fields: absent equals `null` | skip the key; `gs_w_null` also works. Reader accessors take NULL and return the default |
| strings are valid UTF-8 | `gs_w_str` escapes `"` `\` and control characters; valid UTF-8 passes through; any invalid byte (a Latin-1 or CP437 game string) becomes U+FFFD, so one bad byte cannot make the core reject a line |
| opaque payloads (`Event.data`, `Entity.state`, `ui.card`, `admissible`) | write them with the normal calls, or `gs_w_raw(w, "{...}")` for a pre-built JSON value (you vouch that it is valid) |
| `id` is null only for an unparseable line | done by `gs_run` |
| flush stdout after every line; logs to stderr only | done by `gs_run` (`write(2)` per line) and `gs_protect_stdout` |
| `text` must equal the `lines` joined by `"\n"` | build perception with `gs_lines`: `gs_line(&L, GS_GAME, NULL, "HP %d", hp)`, `gs_line(&L, GS_DERIVED, "rule text", ...)`, `gs_line(&L, GS_AUTHORED, ...)` (or source `NULL`), then `gs_w_lines(w, &L)` inside the Perception object writes both `text` and `lines` |

## Stdout protection

`gs_protect_stdout()` runs `fd = dup(1); dup2(2, 1);`. The protocol uses the saved `fd` (marked close-on-exec); fd 1, and with it C `stdout`, now points at stderr. A stray `printf`, `puts`, SDL log line or a library that writes to stdout therefore shows up in the core's stderr passthrough instead of interleaving with a JSON line on the protocol pipe, which the core would read as a crash. It only helps if it runs before the game's first output, so call it first in `main`.

## Hashing and `state_dump`

`on_dump` fills a `gs_dump` and sets the tick:

```c
gs_dump_begin(d);
gs_dump_field_int(d, "tick", g->tick);
gs_dump_field_num(d, "player.x", g->x);      /* %.17g */
gs_dump_field_str(d, "scene", g->scene);     /* \ and newlines escaped */
gs_dump_end(d);
```

The text is `key=value\n` lines; the loop returns it for `state_dump` and its FNV-1a 64 as 16 lowercase hex digits for `state_hash`. The core diffs dump lines to show which field diverged, so give every field its own line and a stable name. **Dump fields in a fixed order, written in the code, never by iterating a hash table by bucket or by address, and never print a pointer.** `gs_fnv64_update(h, buf, len)` (start from `GS_FNV_INIT`) and `gs_fnv1a64(buf, len, out17)` are exposed for hashing raw bytes. Known FNV-1a 64 vectors: `""` is `cbf29ce484222325`, `"a"` is `af63dc4c8601ec8c`, `"foobar"` is `85944171f73967e8`. Raw struct bytes are only safe when there is no padding, no pointers and no uninitialized members.

## Determinism hazards for C games

Replay runs every step in a fresh process, so anything the process picks up from the environment must be pinned in `reset`.

- **Uninitialized memory in state.** `malloc` garbage, stack garbage and struct padding differ per process (ASLR, allocator). `calloc`/`memset` everything you hash or simulate from; hash fields, not raw structs, unless the struct is packed and fully initialized. Run the adapter under `-fsanitize=address,undefined` (and valgrind on Linux) while bringing it up.
- **`time()`, `clock()`, `gettimeofday`, `SDL_GetTicks`, `SDL_GetPerformanceCounter`.** Derive time from the tick count: `t = tick / tick_rate`. Games that sleep to hit a frame rate need the wait removed, not the logic.
- **`rand()` / `srand(time(NULL))`.** Seed from `reset.seed` before the game's first draw (`srand(seed)`, or the game's own LCG), and seed again on every `reset`. Better still, one stream per system. `rand()` is not the same sequence across libcs, but replay compares like with like on one machine.
- **Frame timing and `dt`.** One fixed step per tick whatever the step size: `step(m)` then `step(n)` must equal `step(m+n)`. Never feed measured frame time into the simulation.
- **Float accumulation.** `t += dt` splits differently with different step sizes; count integer ticks. Compiler flags (`-ffast-math`, FMA contraction, x87 vs SSE) change float results across builds, so a recording only replays on the build that made it. That is why runs pin the adapter build.
- **Reading files that change.** Saves, config written by the game, caches, logs. Point the game at a read-only snapshot and a private empty `HOME`; never let it write where it will read from later.
- **Hash iteration and pointer ordering.** `qsort` by pointer, iterating a table of pointers, or printing `%p` all change per process. Sort by a creation id.
- **Press edges.** A button held now but not last tick is a press; keep the previous mask in the game state (and in the dump) so splitting a step does not change anything.
- **Pure observation.** `perceive`, `dump`, `layout` must not advance an RNG, a timer or a "since last look" buffer. Games whose drawing code mutates state (a drawn-room variable, say) need their observation to read state directly, not through that code.
- **`setlocale`.** Do not call it; see above.

## Porting SDLPoP's adapter to the header (not done)

`sdlpop/gruesight/adapter.c` (on branch `gruesight-adapter`, 744 lines) hand-rolls everything in the left column. Counting only code that exists solely to speak the protocol, the header replaces roughly 130 lines and the `dup2`; the game driver, events, perception and the state list stay.

| hand-rolled in `adapter.c` | with `gruesight.h` |
|---|---|
| `ob`, `ob_reset`, `ob_need`, `ps`, `pf` (output buffer and printf; lines 30-39) | `gs_w`, `gs_buf_printf` |
| `pjs` (string escaping; passes bytes >= 0x80 through unchecked; 40-49) | `gs_w_str` (escapes control chars, validates UTF-8) |
| `jv`, `jnew`, `jadd`, `jstr`, `jval`, `jget`, `jfree`, global `jp` (reader; 51-97; decodes `\u` above ASCII to `?`, accepts garbage like `{a 1}`) | `gs_parse`, `gs_get`, `gs_as_*`, `gs_free` (strict, full `\u` and surrogates) |
| `send_ok`, `send_err`, `fprintf(pout...)`+`fflush` (637-644) | done by `gs_run`; `gs_error` |
| `main`'s `getline` loop, blank-line skip, "request must be a JSON object" (731-744) | `gs_run(&ops, game)` |
| `int fd = dup(1); pout = fdopen(fd, "w"); dup2(2, 1);` (732) | `gs_protect_stdout()` |
| `handle()`'s op dispatch, `missing op`, `unknown_op`, `layout` unsupported, `quit` (677-729) | the `gs_ops` table; the loop owns dispatch and quit (the adapter's `exit(0)` in `quit` goes away) |
| `hello_build` with `pf`/`ps` and the `K(...)` macro printing JSON by hand (646-672) | `gs_w_begin_object`/`gs_w_kstr`/`gs_w_str_array`; the macro can keep its shape and call the writer |
| `step`: `frames` and `buttons` checks (698-705) | `gs_get_int` + `gs_buttons_mask(names = btn_names)` |
| `fnv`, `fnv_bytes` (317-318) | `gs_fnv64_update(GS_FNV_INIT, ...)`; same algorithm, so existing hashes keep working if you wire `ops.state_hash` to the raw-bytes version |
| `state_hash` and `state_dump_op` as two functions over `quick_process` (324-361) | one `ops.dump` filling `gs_dump_field_*` per `quick_process` entry; the loop makes both ops (the hash then changes, since it hashes text; keep `ops.state_hash` for the raw-bytes hash) |
| perception built as one string, `lines` absent | `gs_lines` would give provenance (`GS_GAME` for HUD and state reads, `GS_DERIVED` for distances and "ledge ahead", `GS_AUTHORED` for the map legend) and removes the text/lines join rule |
| second `reset` refused with `internal` | `gs_error(w, GS_INTERNAL, ...)` |

What it would not touch: the control inversion of the game loop, `setjmp`/`longjmp` landings, event diffing, perception, `quick_process` itself. Net: about 130 of 744 lines go, the reader gets stricter, and the sloppy edges (`\u` handling, unvalidated UTF-8 from game text, `layout`/`quit` special cases) disappear.
