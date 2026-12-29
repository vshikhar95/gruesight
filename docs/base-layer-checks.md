# Base-layer checks

Empirical checks that back decisions in `docs/base-layer-design.md`. Everything here was observed in logs, not read from documentation.

## Check 1: what Claude Code does when an MCP tool call times out or is cancelled (design D7, Task 0.1)

Date: 2026-11-30.

### Verdict

**D7 option 3 stands. Task 2.5 (option 4's extra parameter) stays off.**

- A timeout sends `notifications/cancelled` naming the request, at the moment the timer fires (5.0 s after the call with `MCP_TOOL_TIMEOUT=5000`).
- A client interrupt sends it too, within 34 ms.
- The client never re-sent a call with a new id, in any run.
- A 150 s call was not moved to the background in `-p` mode. It blocked until the server answered.
- One gap remains. SIGTERM to the client sends no cancellation at all (case d). The server only sees a SIGINT, 4 ms later. That is the "client vanishes" row, which D7 already covers with "the last receipt is pending and unseen after a restart".

### Version

- `claude --version`: `2.1.330 (Claude Code)`.
- No `surface.json` exists in this checkout, so that cross-check was not possible. The live handshake shows the same number: the test server logged `clientInfo` `{"name":"claude-code","version":"2.1.330"}` in `initialize`.
- The model was `claude-haiku-5-5`, taken from the profile's `player.md` (`model: haiku`).
- The client also sends a first message, `server/discover` (protocol 2026-07-28), before `initialize` (protocol 2025-11-25). A server must answer it or ignore it. Mine answered `{}`, and the client fell back to `initialize` as normal.

### Method

The thing under test is the client, so the server is a small raw JSON-RPC-over-stdio MCP server written in Python (stdlib only). It answers `initialize` and `tools/list`, exposes one tool `act` that sleeps 30 s (150 s in case e), and logs every incoming and outgoing message with an epoch timestamp. It keeps reading stdin while the tool sleeps, so a cancellation is seen the moment it arrives. It does not stop sleeping when cancelled, so a late answer shows up in the log. Not an rmcp server: rmcp's own handling is a separate question (design D7 (c), test `late_cancel_marks_unseen`).

The launcher is a copy of `players/claude-mcp/` (`run-child.sh`, `.mcp.json`, `.claude/`). Changes, and only these:

| What | Real | Check copy |
|---|---|---|
| `.mcp.json` server command | `${PLAYTRACE_BIN:-playtrace} mcp` | `/opt/homebrew/bin/python3 <scratch>/server.py` (same server name `playtrace`) |
| `MCP_TOOL_TIMEOUT` | `600000` | `5000` for cases a and b; `600000` for c, d, e |
| prompt | the game prompt | "Call the act tool once with command 'look'. Then reply with one sentence saying exactly what the tool returned." |
| output flags | none | `--output-format json` or `stream-json --verbose`; for c and d also `--input-format stream-json` |
| `cd` and `exec` of `HERE` | the repo folder | the scratch copy |

The tool name stayed `act`, so `--tools`, `--allowedTools`, `--agent player`, `--max-turns` (set to 6), `--setting-sources project,local`, `--strict-mcp-config` and `--mcp-config` are the real flags. The player prompt in `.claude/agents/player.md` is unchanged.

One side effect: the scratch folder is not a trusted workspace, so the client printed "Ignoring 3 permissions.allow entries". The `--allowedTools` flags still allowed the tool. This does not affect the timeout behaviour.

Commands (run from `<scratch>`; `run.sh <name> <timeout_ms> <progress 0|1> <extra flags>` wraps the copied launcher and sets `SRV_LOG`):

```
./run.sh a_nop    5000   0 --output-format json                         # first probe
./run.sh a2_nop   5000   0 --output-format stream-json --verbose        # case b (no progress)
./run.sh b_prog   5000   1 --output-format stream-json --verbose        # case a (progress flowing)
python3 drive.py interrupt c_int                                         # case c
python3 drive.py sigterm   d_term2                                       # case d
SRV_SLEEP=150 ./run.sh e_bg 600000 0 --output-format stream-json --verbose   # background check
```

`drive.py` starts `run.sh ... --input-format stream-json --output-format stream-json --verbose`, writes a user message to stdin, waits until the server logs the `tools/call`, waits 6 s, then either writes the interrupt or sends SIGTERM to the client process.

The interrupt is the documented Agent SDK control message: `{"type":"control_request","request_id":"int-1","request":{"subtype":"interrupt"}}` on stdin. The client answered `{"type":"control_response","response":{"subtype":"success","request_id":"int-1",...}}`.

Runs: 7 child runs in total (a_nop, a2_nop, b_prog, c_int, d_term, d_term2, e_bg). d_term was the first SIGTERM run; its server had no signal handler, so it logged nothing about how it died. d_term2 repeated it with a handler.

### Timeout is honoured in `-p` mode

Yes. The call at `t=0` was cancelled at `t=5.0 s` with `MCP_TOOL_TIMEOUT=5000`, and the model got the timeout error below. The 600 s value in the real launcher is the same setting.

### The four cases

Case a is the wall-clock case: the server sends `notifications/progress` every 2 s (the client sets `progressToken` itself). Case b is the idle case: no progress at all. Both timed out at the same 5.0 s, so **progress notifications do not extend the timeout**; there is no separate idle timer.

| Case | Cancellation received? | When | What the model was shown | Re-sent with a new id? | Backgrounded? |
|---|---|---|---|---|---|
| a. timeout, progress flowing (b_prog) | yes, `reason: "SdkError: Request timed out"` | 5.03 s after the call; progress at 2 s and 4 s did not reset it | `is_error` tool result: `MCP server "playtrace" tool "act" timed out after 5s` | no, one `tools/call` | no |
| b. timeout, no progress (a2_nop, a_nop) | yes, same reason | 5.02 s after the call | the same text | no | no |
| c. interrupt in stream-json mode (c_int) | yes, `reason: "AbortError: remote-cancel"` | 34 ms after the interrupt was written (6.2 s after the call) | an `is_error`-style tool result starting "The user doesn't want to proceed with this tool use", saying the call "was stopped while running, not refused before it ran. It may have run in part or in full", then a user line `[Request interrupted by user for tool use]`. The connection survived: a follow-up user message was answered normally. | no | no |
| d. SIGTERM to the client (d_term2) | **no `notifications/cancelled`**. The server received **SIGINT** 4 ms after SIGTERM was sent to the client. No EOF was logged before the signal ended the server. | 4 ms | nothing (the client exited with code 143) | no | no |
| e. 150 s call, timeout 600 s (e_bg) | not applicable | not applicable | after 150 s the real result `SLOW RESULT after sleep` | no | **no**: the client blocked for the full 154 s, then the model used the result |

Late answers: in c, the server answered at 30 s after the call was already cancelled. The client ignored it (the next turn was unaffected). In a and b the client had already killed the server by then, so there was no late answer.

What happens to the server after a timeout: in the a and b runs the server logged nothing after the cancellation, and its 30 s answer never appeared, so it was gone before then. I did not capture how it ended.

### Raw log excerpts

Server log lines are `<epoch seconds> IN|OUT <json>`; long lines are shortened with `...`.

Case b (idle timeout, no progress), call at `…618.624`, cancellation at `…623.641`:

```
1796043618.624 IN {"method":"tools/call","params":{"name":"act","arguments":{"command":"look"},"_meta":{"claudecode/toolUseId":"toolu_016y...","progressToken":2}},"jsonrpc":"2.0","id":2}
1796043623.641 IN {"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":2,"reason":"SdkError: Request timed out"}}
```

What the model saw (client stdout, `tool_result`):

```
"content":"MCP server \"playtrace\" tool \"act\" timed out after 5s","is_error":true
```

Case a (progress flowing, still timed out at 5 s; the progress lines are the server's own output):

```
1796043630.636 IN  {"method":"tools/call","params":{... "progressToken":2}},"jsonrpc":"2.0","id":2}
1796043632.647 OUT {"method":"notifications/progress","params":{"progressToken":2,"progress":2.01,"total":30.0}}
1796043634.656 OUT {"method":"notifications/progress","params":{"progressToken":2,"progress":4.02,"total":30.0}}
1796043635.666 IN  {"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":2,"reason":"SdkError: Request timed out"}}
```

Case c (interrupt):

```
driver: 1796043664.012 sent interrupt control_request
server: 1796043657.837 IN {"method":"tools/call", ... "id":2}
server: 1796043664.046 IN {"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":2,"reason":"AbortError: remote-cancel"}}
server: 1796043687.939 INFO tool finished sleeping id=2; answering     (late answer, ignored by the client)
client: {"type":"control_response","response":{"subtype":"success","request_id":"int-1","response":{"still_queued":[]}}}
```

Case d (SIGTERM; the server's only line after the call is the signal):

```
driver: 1796043778.388 sent SIGTERM to client pid <pid>
driver: 1796043779.393 client exit code 143
server: 1796043772.211 IN {"method":"tools/call", ... "id":2}
server: 1796043778.392 INFO server got signal SIGINT
```

Case e (long call, timeout 600 s): one `tools/call` at `…660.453`, the answer at `…811.031` (150.6 s later), and the model's final reply was `The tool returned "SLOW RESULT after sleep" and nothing else.` No second `tools/call`, no background-task marker in the output.

### Caveats

- One client version (2.1.330), one platform, one run per case. The timeout and interrupt results are the same across the repeated runs (a_nop, a2_nop for b), but cases a, c, d and e are single runs.
- The server is not rmcp. This check shows what the client sends; it does not show what rmcp does with it. D7 (c) still needs `late_cancel_marks_unseen`.
- "Not backgrounded" holds for `-p` mode with `--max-turns 6` and one tool call. It does not rule out backgrounding in interactive mode, or when the model calls several tools at once. The playtrace launcher always uses `-p`.
- The model re-sending a call is a different thing from the client re-sending. The model was told to call the tool once and, after the timeout error, stopped. A model that chooses to call `act` again is the case D7 (b) handles by step ID. I did not test how often a model does that.
- Case d stops short of EOF: the client's SIGINT arrives first, and it ended the server before it could read an EOF. Whether a server that ignores SIGINT would later see stdin close was not tested.

### What this means for the plan

- Option 3's rule (c) (a cancellation marks the pending receipt unseen) will fire for timeouts and for interrupts. The connector gets a cancellation naming the request in both cases.
- A client that is killed (case d) gives the connector no cancellation. The connector learns of it only by the process ending, so "a new connector starts with the last receipt pending and unseen" is the rule that covers it. That row of D7 (d) is already in the design.
- Nothing here needs the player to pass a sequence number, so Task 2.5 stays off.
- Timeout nesting (design D7): the client's per-server timeout is a hard wall-clock, since progress does not extend it. The connector's wait and the step deadline must both be shorter than the value in `run-child.sh`.

## Check 2: does operator context reach a launched player? (Task 4.1 follow-up)

Date: 2026-12-01. Claude Code 2.1.330. Player model: the profile's own (`claude-haiku-5-5`). Four model runs (one failed).

### What was launched

`players/claude-mcp/run-child.sh 3 <prompt> --output-format stream-json --verbose` at commit `4a5617c`, with the flags unchanged (`--agent player --setting-sources project,local --strict-mcp-config --mcp-config .mcp.json --tools ... --allowedTools ...`, `CLAUDE_CODE_DISABLE_ADVISOR_TOOL=1`, `MCP_TOOL_TIMEOUT`). The environment was the relay's: `env -i` with the real `HOME`, a minimal `PATH`, `USER`, `LOGNAME`, `TERM`, and the `PLAYTRACE_*` variables. Working directory a scratch folder, stdin `/dev/null`.

Changes, and only these: `PLAYTRACE_BIN` pointed to a wrapper that starts a stub MCP server with the five tools (`step`, `look`, `help`, `note`, `notes`); `MCP_TOOL_TIMEOUT` was set by hand so the launcher did not need `playtrace mcp-timeouts`. The scratch copy is an untrusted workspace, so `claude` said it ignored the profile's `settings.json` allow list. That does not change what context loads.

### What reached the player

| Kind of operator context | Reached the player? | Evidence |
|---|---|---|
| Global instructions file | no | The player listed only the agent file's own text; both marker questions were answered "no" |
| Repository and ancestor instruction files | no (none exist) | No `CLAUDE.md` in any ancestor of the real worktree (they hold `.claude/` folders; paths only were looked at, nothing was read); the player showed no project document |
| Auto-memory | no | Memory index not mentioned; markers absent |
| User settings and hooks | no, not observed | `--setting-sources project,local` leaves out user settings; no injected text. Hooks were not separately proven |
| User plugins, skills, slash commands | no | The init event lists 4 built-in plugins and Claude Code's built-in skills and commands, none of the operator's |
| User MCP servers | no | Init lists only `playtrace` (connected); `--strict-mcp-config` |
| User agents | no | Init lists the built-in agents and `player` |

The tools in the init event were exactly the five playtrace tools, on the profile's model.

A fourth probe with a throwaway `HOME` could not run: with an empty `HOME` the CLI answers "Not logged in", so authentication lives under `HOME`. A throwaway `HOME` would need credentials copied in. That was not tried.

### Verdict and residual risk

**Safe as it is, for what was observed.** Nothing from the operator's global file, memory, plugins, skills, agents or MCP servers reached the player. The only context was the profile's agent text and the game tools. **Residual risk:** project-level `.claude/` folders exist in ancestors of the real worktree (settings only, no instruction file today), so a future `CLAUDE.md` in the repository or in a parent folder would be loaded by players. Possible guards, both untested: the environment variable `CLAUDE_CODE_DISABLE_CLAUDE_MDS=1` if this version supports it, or launching from a folder outside the repository.

## Check 3: a real checkpoint through the new store (Task 4.1 follow-up)

Date: 2026-12-01. No model calls. Everything ran in a scratch folder with its own workspace; the original run folder was not touched.

### What was done

A real checkpoint of the first memory experiment was copied: a legacy run directory (no `run.id`; 3 inputs, last tick 44, 4 hashes; itself a fork child; 24 KB; a game at 12 ticks a second). It was imported, then closed-run commands and one live child were run on it.

| # | Step | Result | Time |
|---|---|---|---|
| 1 | Copy the directory and checksum its 7 files | ok | |
| 2 | `workspace init` | ok | 0.02 s |
| 3 | `import --out <ck>-imported` | ok; the fork child was imported as a plain run | 0.32 s |
| 4 | Checksum the copy again | identical (see the finding below for a later change) | |
| 5 | `run-counts` | steps 3 (equals the 3 inputs), ticks 44, deaths 0, 1 episode (truncated), end reason `quit`, step grain `input` | under 0.01 s |
| 6 | `export`, then `replay` of both | same `run_sha256`; 44 ticks and 4 hashes verified | 0.19 s each |
| 7a | `fork --at 44` | ok; the child has a `run.id` | 0.22 s |
| 7b | `daemon start` on the child | serving at tick 44; rebuild budget 600 s, step deadline 300 s | 0.21 s |
| 7c | `act` look, help, wait 4, hold left 6, a two-input action, hash | ok; tick 44 to 62 | each under 0.02 s |
| 7d | `run-counts` while the child was open | refused, as designed | |
| 7e | `close --reason closed_by_harness` | ok, silent | 0.01 s |
| 7f | `daemon status` after the close | "not running", exit 1 | |
| 7g | `run-counts` of the child | steps 3, ticks 18 (the inherited 44 are not counted), end `closed_by_harness`, step grain `call` | |
| 7h | `replay` of the child | 62 ticks, 8 hashes | 0.19 s |
| 8 | Second import of the same run | refused: it names the stored run and the directory to restore | |
| 8 | `act` on the legacy copy | refused, and names `playtrace import` | |
| 9 | `workspace check --runs` | 0 open runs, 0 orphans, 0 unlocated | |
| 10 | `daemon stop`, then look for stray processes | none left | |

### What it found

- **A refused command wrote into the legacy directory (fixed).** The refused `act` appended its error text to `private/view.log` (0 to 155 bytes); all other files stayed identical. A refusal must write nothing. Fixed in `b663634`: a test now compares a recursive listing (path, size, hash) before and after each refused command (`act`, `daemon start`, `fork`, `close`) on a legacy directory, a run of another workspace, and a step on a closed run. The original run folder was never touched.
- **`act` and `replay` need `--game <dir>`** when no `playtrace.toml` lies one or two levels above the run, and the run does not remember its game. The flag goes before the command (`act [flags] <run> <command>`). The error printed a literal `<run>` instead of the path; also fixed in `b663634`.
- A forked child's `config.toml` keeps relative paths (the lexicon, the notebook) that do not resolve from another folder. The child still worked; this is cosmetic.
- `daemon status` exits 1 for a closed run, `daemon stop` on a stopped daemon exits 0, and `close` prints nothing on success. Scripts must expect all three.

### The limit

The checkpoint is tiny: 3 inputs and 44 ticks. This check says nothing about long runs. Rebuild time, the rebuild budget and the step deadline were not exercised on real data, and the larger or later-tick checkpoints were not tried.
