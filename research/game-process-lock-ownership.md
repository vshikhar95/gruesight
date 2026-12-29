# Who owns the game process, the run lock and the database writer

Research for wayfinder ticket #2 (map #1). Question: under the SQLite-first design (`docs/run-data-model.md`, draft 2), which process owns the **game daemon** (the background process that keeps one run's game adapter alive), the **per-run lock** and the **database writer**? This note gathers facts and options only. It does not pick one: the architect ticket (#5) does.

Terms. The spec calls one `act` call a "command"; `GLOSSARY.md` avoids "command" for game input and "session" for a run, so here: **act call** = one `act` invocation (the spec's command), **relay run** = one run the relay plays (the relay's "session"). A **step** is as in `GLOSSARY.md`.

Every reason below is labelled **[design]** (holds on a clean slate) or **[protects existing]** (only keeps current code, tests or data working). Redo cost is "if we pick this and later need another".

Sources: repo code at `e52b501` (main); `codex/local-workflow` at `b8a42b2`; sqlite.org pages named inline, read 2026-11-29.

## 1. Facts: how main holds locks and spawns the game today

| Piece | What it does | Where |
| --- | --- | --- |
| `run.lock` | Advisory `flock` (Rust `File::try_lock`, polled every 20 ms) on `<run dir>/run.lock`. 60 s wait, then error `run_busy`. Released on drop or process death. | `src/run.rs` `lock` (l.720) |
| `lock_if_run` | Takes the lock only if `<dir>/trace.jsonl` exists; otherwise returns `None`, no lock. | `src/run.rs` l.716 |
| Who takes it | `act` CLI (`src/main.rs` l.887), `note` (`src/notebook.rs` l.568), `fork` on the parent (`src/fork.rs` l.21). Not `autoplay`, `play` or `session` (they run in-process on their own `Run`, no lock). Not the daemon. | grep of `lock_if_run` |
| Lock vs daemon today | The `act` client takes `run.lock`, then asks the daemon over the socket, then drops the lock. The daemon never takes it. So the lock serialises clients, not the engine. | `src/main.rs` `act` / `act_call` |
| Daemon | One process per run, started by `daemon start` (`std::process::Command` re-exec of `daemon serve`, own process group, stdout is a readiness pipe, stderr to `daemon.log`). Rebuilds the engine with `Run::resume` (full replay), then `accept` loop that serves **one connection at a time**. Requests: `Act`, `Ping`, `Stop`. Idle exit (default 900 s) via a watchdog that self-connects. `quit` or `Stop` ends it and leaves/closes the run. | `src/daemon.rs` |
| Socket | Unix socket in a private per-user dir, name = hash of the run dir path (not inside the run dir). Falls back to `/tmp/playtrace-sockets-<uid>` when the path would exceed about 100 bytes (macOS `sun_path` is 104). | `socket_path`, l.127 |
| Daemon writes | The daemon's `Run` appends to `inputs.jsonl`, `trace.jsonl`, `hashes.jsonl`, `wall.jsonl` (four separate appends per step). | `src/run.rs` `step_until` l.398-440 |
| No daemon | `act` falls back to `Run::resume` (replay the whole run) per call. | `src/main.rs` l.923 |
| MCP connector | `Pinned::new` sets `daemon = daemon::running(&run)` once at launch. Each tool call spawns `<bin> act <run> ... [--require-daemon]` as a child, killed after `act_timeout` (answer `result_lost`). In-process `act_lock` (a `Mutex`) refuses a second concurrent act with `act_busy`. The child is killed; the daemon keeps stepping. | `src/player.rs` l.191, 273-282, 501-529; `src/mcp.rs` |
| `autoplay` / `play` | In-process: `Run::create` or `Run::resume`, drives the adapter itself, no daemon, no `run.lock`. | `src/main.rs` l.828-857, `src/autoplay.rs` |
| Relay (bash) | Per relay run: `fork prev --at tick` (takes parent's lock), `daemon start $RUN --idle-secs 3600 --ready-secs 300`, then the player's `playtrace` is a 1-line `sh` stub that `exec`s `relay_wrap.py`, which `execv`s `$BIN act <run> ...`: a fresh process per player call, no state kept between calls. After play: `daemon status`, `act look`, `act quit`, `recap`, `note`, `leak-check`, `agent-ingest`, `replay`, all on the run dir; `relay_lib.py endtick` reads `inputs.jsonl`, other `relay_lib` calls read `trace.jsonl` / `wall.jsonl`. An `EXIT` trap runs `daemon stop` on the current run. | `scripts/stage_c/relay.sh` l.88-91, 159, 210, 227-229, 253-289; `relay_wrap.py`; `relay_lib.py` l.68, 134 |

Facts that matter for the options:

1. **The lock does not cover the engine today.** The client holds it; MCP kills the client at the timeout; the daemon keeps stepping with nobody holding the lock (`src/player.rs` `spawn_timed`). The spec says the same (§4.3).
2. **There is no per-run commit point today.** Four appends per step, no transaction. The spec's blocker (a) is this.
3. **Every writer process is a fresh process except the daemon.** The relay stub, the MCP connector's child and the CLI are all one-shot. Only the daemon has memory between calls.
4. **One daemon, one request at a time.** The accept loop is serial (`src/daemon.rs` l.215-250); `Ping` also waits behind a running step, since the connection is only read when `accept` returns.
5. **`daemon start` is racy by design.** `serve` pings, then binds (`remove_file(sock)` then `bind`). Two concurrent starters can both pass the ping. Today harmless-ish because the relay starts exactly one; with "`act` starts a daemon if none" (spec §4.1) it becomes common, and the lock would be the arbiter.
6. **Spawned children and the lock fd.** Rust's `File::lock` documents that the lock lasts until every duplicated or inherited handle is closed (doc.rust-lang.org `std::fs::File`). Rust std opens files close-on-exec, so the adapter child the daemon spawns should not inherit the fd; I have not re-verified that against the std source or tested it. If it were inherited, a dead daemon with a living adapter would keep the run locked.

## 2. Facts: how Codex's branch does it

`git show codex/local-workflow:src/workspace.rs` (491 lines), command `playtrace workspace act`:

- **No daemon.** `act` is one process per call.
- **Lock.** `<workspace>/locks/<run id>`, opened create+write, then `lock.lock()` (blocking `flock`, **no timeout**), held to the end of the function. A second lock file, separate from `run.lock`, which this path does not use.
- **Sequence.** Under the lock: look up `(run_id, command_id)` (saved receipt returns); check `head == expected` and `!closed`; `Records::project` the whole run from the database into a temp dir (writes all four JSONL files); `Run::resume` (full replay of that dir); run the command with `run_line`; read the new records back from the temp dir; then one `BEGIN IMMEDIATE` transaction: `UPDATE runs ... WHERE head_sequence = ?` (must hit one row), insert the command row and its `input_steps`, commit. Reply after commit.
- **Cost.** O(run length) project plus O(run length) replay per act call. The spec (§4.1, §9 item 2) already rejects this.
- **Settings.** `busy_timeout` 5 s, `synchronous=FULL`, foreign keys on; no `journal_mode=WAL`, no `fullfsync` (spec §9 item 4).
- **Crash windows tested.** Kill after stepping and before the transaction; injected write failure; lost reply; concurrent retries (per HANDOFF.md). Not tested: abort inside the commit (spec §9 item 1).
- Not connected to the daemon, the MCP connector or the relay (HANDOFF.md "next" item 1).

So Codex's lock does the same job as the spec's: keep one writer stepping a copy of the run at a time. The difference is only which process holds it and for how long (one call vs the daemon's life).

## 3. Facts: what SQLite allows

All from sqlite.org unless stated.

- **One writer at a time, readers don't block.** WAL "only one writer can operate at a time"; readers and the writer run concurrently (wal.html §1, §2.2). This is **per database file**: with one database per workspace (spec decision (e)) commits for all runs serialise on one writer lock. Commits are short, so this is a limit on commit rate, not on engine stepping, which happens outside the transaction (spec §4.2).
- **WAL needs one host.** The wal-index is shared memory, so all processes must be on the same machine and not on a network filesystem (wal.html §1, §2.2). Every option below satisfies this.
- **Busy handling.** `busy_timeout` installs a handler that sleeps up to N ms total, one handler per connection (c3ref/busy_timeout.html). `BEGIN IMMEDIATE` takes the write lock at the start so later statements through COMMIT don't return `SQLITE_BUSY`; `BEGIN IMMEDIATE` itself still can (rescode.html, SQLITE_BUSY). A deferred transaction that reads and then writes can fail with `SQLITE_BUSY_SNAPSHOT` (WAL only) when another connection wrote in between; the page does not say the busy handler helps there (rescode.html; lang_transaction.html). In WAL mode IMMEDIATE and EXCLUSIVE behave the same (lang_transaction.html).
- **SQLite's locks are not per run.** Unix locking is POSIX advisory locks on the database file (lockingv3.html §6); one RESERVED lock at a time (lockingv3.html §3, §5). SQLite gives no way to say "only process P may write run R"; the `UPDATE ... WHERE head_sequence = expected` and the unique `command_id` are the only per-run guards (spec §4.3).
- **Crashes.** A process that dies mid-write leaves a WAL that the next opener recovers; during recovery other openers may see `SQLITE_BUSY_RECOVERY` (rescode.html). Separating `-wal` from the database can lose commits or corrupt (wal.html §4, howtocorrupt.html §1.3-1.4). The kernel drops a dead process's `flock` (OS behaviour; Rust docs: released when the handle closes), so a crashed daemon never leaves a stale `run.lock`.
- **Last connection closing.** The last connection to close runs a final checkpoint and deletes the `-wal` and `-shm` files (wal.html §4, §6). A process that opens and closes a connection per act call, with no other connection open, pays that checkpoint and file churn each call.
- **Checkpoints.** A checkpoint cannot reset the WAL while a reader is using it; permanent overlapping readers mean the WAL grows without bound (wal.html §2.2, §6). `wal_checkpoint` FULL, RESTART and TRUNCATE invoke the busy handler while waiting; PASSIVE does not (pragma.html).
- **Durability on macOS.** `PRAGMA fullfsync` is off by default and only macOS supports it; `synchronous=FULL` in WAL is fully durable, `NORMAL` can lose a transaction on power loss (pragma.html). Same for every option; only the writer's process pays.
- **WAL bug.** Two connections writing or checkpointing at the same instant corrupted WAL databases in 3.7.0 to 3.51.2; fixed in 3.51.3 (backports 3.44.6, 3.50.7) (wal.html §11). Applies when more than one process writes, so options A and B (many writer processes) are exposed on old libraries; option C (one writer) is exposed less, but Python's `relay_lib.py` would still be a second writer unless it goes through the server.
- **Exclusive locking.** `locking_mode=EXCLUSIVE` works in WAL without shared memory but then no other process can read the file (pragma.html).
- **Other processes touching the file.** Closing *any* file descriptor for the database file in a process drops that process's SQLite POSIX locks (howtocorrupt.html §2.2, lockingv3.html §6); and copying a database mid-transaction or without its `-wal` is unsafe, use `VACUUM INTO`, the backup API or `sqlite3_rsync` (howtocorrupt.html §1.2). So a process that holds a connection must not also read or hash the `.db` file with plain file I/O. Do not use the database file as the lock file.
- **fork.** Don't open a connection, fork, and use it in the child (howtocorrupt.html §2.7). The daemon starts by `Command` re-exec (fresh process), which is fine; a design that forks workers after opening the connection would not be.
- **flock vs SQLite's locks on macOS.** `flock` (what `std::fs::File::lock` uses on Unix) and SQLite's POSIX locks are different mechanisms on different files here (`run.lock` vs the database), so they don't interact. I did not find a primary source that states how macOS treats `flock` vs `fcntl` locks on one file; not needed as long as `run.lock` stays a separate file. sqlite.org's `unix-flock` VFS is not listed on vfs.html; the default `unix` VFS is used.

## 4. Facts from the spec's review record (§11) and the blockers

Spec §11 (draft 1 review, relay-mechanics lens) found, in draft 2's own words:

1. "The daemon, not the `act` client, owns the lock and the commit; `lock_if_run` would have silently skipped the lock for database runs; the daemon has no `command_id` in its request today."
2. "Stage 2 would have broken the relay, which runs `replay`, `recap`, `leak-check` and `agent-ingest` on the run dir; they now run on a projection, and `new`/`session` moved into stage 2."

Draft 2 settled both as: daemon owns lock and commit (§4.1, §4.3, decision (g)); after stage 2 the relay writes a projection (`workspace project RUN DIR`) and runs the unmoved readers on it (§7). The ticket asks for the options with these as given, so draft 2's answer is option A below, not yet challenged. Facts the spec leaves open, found while reading code:

- **Who else takes `run.lock` while a daemon holds it for life?** If the daemon holds the lock for its whole life (§4.3), then `note` on that run (`src/notebook.rs` l.568, takes the run lock today) and any retained `lock_if_run` caller would wait 60 s then `run_busy`. The relay's `note` (l.262) runs after `quit`, when the daemon has exited, so it works there; the writer-note and any `note` during play would not. The spec says `note` moves to the notebook's lock in stage 4 and `fork` takes no parent lock; until then the stage-2 `note` and `fork` paths need an explicit decision. Under A, clients never take the lock, so `act` itself does not self-deadlock; this must be true of every client path.
- **Daemon start race** (fact 5 above): needs the lock, not the ping, to decide who serves. A loser should become a client, not fail after 60 s.
- **Socket path.** Spec: `<workspace>/runs/<run id>/daemon.sock`. Main hashes the path into a short private-dir name because of the 104-byte macOS `sun_path` limit. `~/playtrace-workspace/runs/<32 hex>/daemon.sock` is about 80 bytes for the default workspace; a longer home path or workspace path breaks it. This also changes the access model: today a private-dir socket per run; a socket inside the workspace is reachable by whoever can reach the workspace dir.
- **Relay reads after the game.** `endtick`, `wall.jsonl` counts, `replay`, `recap`, `leak-check`, `agent-ingest` read run files at relay end. After stage 2 the run dir has none of them until a projection is written, and the daemon must have committed everything first (the relay already does `act quit` first, which makes the daemon `finish`). **The relay's EXIT trap `daemon stop`** and `daemon_alive_at_end` are about the daemon's life, not the lock.
- **Player-visible path.** The player's `playtrace` stub is a fresh process per call; the spec keeps its last acknowledged head in `<workspace>/runs/<run id>/head.<agent session>` (§4.4). A writer process model that doesn't keep state needs that file or equivalent; one that has a server could keep it in the server.

## 5. Options

Common to all: engine stepping happens outside the transaction; the commit guard (`UPDATE ... WHERE head_sequence = expected`, unique `command_id`) is the correctness backstop in every option; the Python `relay_lib.py` reads (and, in stage 1, writes the study tables) the same file under WAL.

### Option A: the daemon owns the engine, `run.lock` and the database writer; `act` is a client (spec draft 2)

How. One daemon per run, started by `act` if none. Holds `run.lock` for its whole life, one connection, commits each act call in one `BEGIN IMMEDIATE`. Clients (CLI, MCP child, relay stub) send `command_id` + `expected_seq` over the socket and print the receipt.

Facts. This is the existing daemon plus a lock and a database connection; the request type gets two fields (spec §4.1; `Request::Act` today has neither). Engine, lock and writer die together, so a crash cannot leave a lock without an engine or an engine without a lock. Many processes (one per live run) share one database file; commits serialise on SQLite's single writer, with `busy_timeout` as the wait. Client being killed by the MCP timeout no longer matters: the daemon still commits and the retry reads the receipt by derived command ID.

Failure modes.
- Daemon crash mid-commit: outcome unknown; spec's recovery (reopen, look up the command ID, rebuild engine from the committed prefix) handles it. Costs one replay.
- Daemon wedged (adapter hangs): it holds the lock and answers nobody; clients wait with no timeout (`call` has none), the idle watchdog doesn't fire while a request is `BUSY`. Needs a request deadline and a kill path; none exists today.
- Daemon start race and stale socket (section 4): arbitrated by the lock; needs code.
- Anything else that takes `run.lock` for that run waits 60 s (`note`, old `fork`): see section 4.
- Several writer processes at the same instant, on SQLite older than 3.51.3: the WAL-reset bug (wal.html §11); the spec already requires a version check.
- Idle exit (900 s default, 3600 s in the relay) and `Stop` drop the engine; the next act call rebuilds it by replay, O(run length). Same as today's `daemon start`.

Redo cost. Switching later to B is small: the daemon's loop body is the same function a one-shot process would call; the lock moves from "daemon life" to "one call". Switching to C is moderate: per-run daemons become engines inside a server; socket and request types reused. **[design]** reasons for A: engine ownership and lock coincide; no per-call replay (O(n²) per run otherwise, spec decision (g)); survives a killed client. **[protects existing]**: reuses `src/daemon.rs`, its `Request`/`Response`, `--require-daemon`, the relay's `daemon start/status/stop` and EXIT trap, `act`'s CLI contract (so `relay_wrap.py` is unchanged).

### Option B: each CLI process holds the lock and writes (Codex's shape, one lock)

How. No long-lived daemon for writes. Each act call takes the one lock (`run.lock` or `locks/<id>`), loads the run, steps, commits in one `BEGIN IMMEDIATE`, drops the lock. Reply after commit.

Facts. This is Codex's code with the lock file unified. Engine state does not live between calls, so every call rebuilds the engine: O(run length) project + replay (Codex), O(n²) per run. The spec's relay chains reach 15-30k ticks by k=10 (`docs/relay-design-B.md`), and README says replay-per-act "gets slow past ~10k ticks". A snapshot-restoring adapter would remove this, but the spec says that is not available yet (§7 "Replay cost per chain"). With a daemon kept only as a cache that clients can bypass, the lock must be taken by whichever of client or daemon steps, which brings back two engine holders.

Failure modes.
- Killed client mid-step (MCP timeout) drops the lock via process death, which is clean, but the step is lost before commit; the retry steps again. That is correct (nothing committed), only slow.
- Blocking `flock` with no timeout (Codex) hangs a caller behind a stuck holder; main's `lock` has the 60 s `run_busy` instead.
- Per-call open and close of the connection: with no other connection open, each close checkpoints and deletes `-wal`/`-shm` (wal.html §4, §6); readers (viewer, `relay_lib`) arriving between calls recreate them.
- Many short-lived writers to one file: same WAL-reset exposure as A, higher frequency.

Redo cost. Going from B to A: add the long-lived process and move the lock; engine code reused; the CLI path remains as the fallback. Low. **[design]**: simplest crash story (no long-lived state, nothing to rebuild or recover except the database); **[protects existing]**: matches Codex's tested code and tests (`tests/workspace.rs`), and `lock_if_run` callers, and the bash relay needs no daemon management. The cost axis (O(n) per call) is **[design]** and is what the spec rejected.

### Option C: a single workspace server owns all engines, locks and the one writer connection

How. One long-lived process per workspace. Clients (CLI, MCP child, relay stub, `relay_lib.py`) talk to it over one socket. It spawns one adapter per live run, keeps one database connection (or one writer plus readers), and takes locks in memory (or `run.lock` files so a stray CLI cannot step the same run).

Facts. SQLite then has one writer process, so the WAL-reset bug, `SQLITE_BUSY` between runs and writer-side checkpoint contention mostly go away (wal.html §11, §2.2); a `locking_mode=EXCLUSIVE` variant would also remove shared memory, but then no other process may read the file (pragma.html), which breaks direct reads by `relay_lib.py`, the gates and the viewer unless they all go through the server. The server must be started by something: today nothing in the repo manages a workspace-wide process, and the relay's lifetime is per study, the MCP connector's per session. Today's daemon is serial per run; a server serving many runs at once needs concurrency (threads or async) the current daemon does not have, or one slow adapter stalls every run. Access control: today the socket and its name are per run, and `relay_wrap.py` pins the run in the stub; with one socket, every request must name a run and the server must check it against the caller's binding (a player must never name another run).

Failure modes.
- Server crash or restart takes all live runs' engines down; each rebuilds by replay on the next act call. A wedged adapter blocks others unless the server isolates them.
- Single point of failure for studies running concurrently (not established whether the relay ever plays two runs at once; `relay.sh` looks serial per process, I did not check `driver*.sh` for parallel launches).
- Start-up ordering: who starts it, who stops it, what the relay's EXIT trap does.
- Version skew: a study pins its binary (`<study>/bin/playtrace`); one server per workspace could be a different build from the study's binary, so the request protocol would need versioning across pinned binaries.

Redo cost. Highest: a new process type and protocol, a concurrency model, lifecycle management, and every client changes. Going from C back to A is also work (split engines out again). **[design]**: one writer; central place for quotas, sealing and the head files. **[protects existing]**: none; it breaks `relay.sh`'s `daemon start/stop` and per-run socket.

### Option D (variant of A that the facts exclude): daemon owns engine and lock, the `act` client commits

How. Daemon steps and returns events; the client writes the transaction.

Facts and failure. The MCP child is killed at `act_timeout` while the daemon is still running (`src/player.rs`), so a step whose client dies is stepped in the daemon and never committed: the engine runs ahead of the database, which is the failure the spec's draft 1 review named. Only listed here so the architect doesn't re-derive it. Redo cost not applicable. **[design]** reason against.

## 6. Matrix

| | A: daemon owns all | B: CLI writes under lock | C: workspace server |
| --- | --- | --- | --- |
| Engine between calls | yes, per run | no (replay per call) | yes, all runs |
| Lock holder | daemon, for its life | each call | server (memory, optionally `run.lock`) |
| Writer processes on the db | one per live run | one per call | one |
| Replay per act call | none (once at daemon start) | O(run length) | none |
| Client killed mid-step | no effect | step lost, retry re-steps | no effect |
| New code | lock + connection in daemon, request fields, start race, step deadline | lock unification, WAL/open helper | server, concurrency, lifecycle, protocol |
| Relay stub and CLI contract | unchanged | unchanged | changed (socket to one server) |
| Open facts | `note`/`fork` vs held lock; wedged-adapter deadline | cost on 15-30k tick runs | concurrency of runs, start/stop owner |

## 7. Not established

- Whether the adapter child inherits `run.lock`'s descriptor (section 1, fact 6): to test by killing a daemon with a live adapter and trying `try_lock`.
- Measured per-act replay time at 15-30k ticks for B: `docs/relay-design-B.md` and the README give only the qualitative bound ("slow past about 10k ticks"); I did not read the pilot report for a measured number.
- Whether any study driver plays two runs of one workspace at once (matters for C and for commit contention in A).
- How macOS orders `flock` vs `fcntl` locks on a single file: no primary source found; irrelevant while `run.lock` is its own file.
- Behaviour of the busy handler in `SQLITE_BUSY_SNAPSHOT` (rescode.html does not say).
