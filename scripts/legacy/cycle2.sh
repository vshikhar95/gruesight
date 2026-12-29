#!/usr/bin/env bash
# Stage C: one blind-Haiku cycle from a forked post-intro base. The arm lives in the base's header (facts, told_override), so the
# agent cannot pick it. Like scripts/agent_cycle.sh (same prompt text), but: the fork is made here (no diffing runs/), max-turns is
# ACTS+15, no bundle/judge/export, and a cost is always written (OTel cost_usd, else claude's total_cost_usd).
# usage: cycle2.sh <game-dir> <arm> <base-run> <base-tick> <cycle-id> [notebook|-]      env: ACTS (40), SCRATCH
# Copy of cycle.sh with (a) a notebook arg: --notes/--notebook are not stored in a header, so the agent gets a wrapper named
# playtrace that adds `--notes=both --notebook NB` to act and `--notebook NB` to note/notes (the prompt text is unchanged
# except for the path), (b) a final `look` saved to cycle/final-look.txt (position of a run that never jumped).
# prints one JSON line {run, cost, ...}; the metrics come from metrics.py.
set -u
GAME=$1 ARM=$2 BASE_RUN=$3 BASE_TICK=$4 CID=$5 NB=${6:--}
HERE=$(cd "$(dirname "$0")/../.." && pwd)
REAL=$HERE/target/release/playtrace; PT=$REAL; ACTS=${ACTS:-40}
SCR=$(mktemp -d "${SCRATCH:-${TMPDIR:-/tmp}}/stagec-cycle.XXXXXX"); cd "$SCR" || exit 2
RUN=$(env -u CLAUDE_CODE_SESSION_ID "$REAL" fork "$BASE_RUN" --at "$BASE_TICK" --out "$BASE_RUN-cyc$CID" 2>/dev/null | sed -n 's/^run //p')
[ -d "$RUN" ] || { echo "fork failed" >&2; exit 2; }
if [ "$NB" != "-" ]; then
  mkdir -p "$SCR/bin" "$(dirname "$NB")"
  printf '#!/bin/sh\nsub=$1; shift\ncase $sub in\n  act) exec "%s" act --notes=both --notebook "%s" "$@";;\n  note|notes) exec "%s" "$sub" --notebook "%s" "$@";;\n  *) exec "%s" "$sub" "$@";;\nesac\n' "$REAL" "$NB" "$REAL" "$NB" "$REAL" > "$SCR/bin/playtrace"
  chmod +x "$SCR/bin/playtrace"; PT=$SCR/bin/playtrace
fi
"$HERE/tools/otelcol/otelcol" --config "$HERE/otel/collector.yaml" > collector.log 2>&1 & COL=$!
trap 'kill $COL 2>/dev/null' EXIT
python3 -I -c 'import socket,time
for _ in range(50):
    try: socket.create_connection(("127.0.0.1",4318),0.2).close(); break
    except OSError: time.sleep(0.2)'
PROMPT="You are playing a video game through the playtrace CLI at $PT. The run already exists, past the intro: $RUN (do not run 'new'). Start with: $PT act $RUN look
It prints the current perception. The game is frozen between commands. Advance it with: $PT act <run-dir> <command>
where <command> is hold <button>... <ticks>, wait <ticks>, wait-until <kind>, look, or help. Run 'act <run-dir> help' once to see the commands and the buttons you can hold.
Play about $ACTS act commands, trying to make progress in the game (finish the objective, clear challenges, survive). Read each result before choosing the next command. Run exactly one playtrace command per tool call. Do not use any other program. When done, reply with one sentence on how far you got."
if [ "${PLAYER_PROFILE:-0}" = 1 ]; then   # isolated player (players/claude): the generic rules are the agent's system prompt
  PROMPT="The playtrace CLI is at $PT. The run already exists, past the intro: $RUN (do not run 'new'). Start with: $PT act $RUN look
Play about $ACTS act commands."
fi
# Notes retest (env NOTES_BRIEF=1): XN arms only get exactly one neutral line; other arms' prompt is unchanged.
NOTES_LINE="A notebook for this game persists across runs; read it or add to it if you want."
case "${NOTES_BRIEF:-0}:$ARM" in 1:XN*) PROMPT="$PROMPT
$NOTES_LINE";; esac
mkdir -p "$SCR/meta"; printf '%s' "$PROMPT" > "$SCR/meta/prompt.txt"
if [ "${PLAYER_PROFILE:-0}" = 1 ]; then
  env -i HOME="$HOME" PATH="$PATH" USER="$USER" LOGNAME="${LOGNAME:-$USER}" TERM="${TERM:-xterm}" PLAYTRACE_ADAPTER_STDERR="$SCR/adapter-stderr.log" \
    CLAUDE_CODE_ENABLE_TELEMETRY=1 OTEL_LOGS_EXPORTER=otlp OTEL_METRICS_EXPORTER=none \
  OTEL_EXPORTER_OTLP_PROTOCOL=http/json OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318 \
  OTEL_LOGS_EXPORT_INTERVAL=1000 OTEL_LOG_TOOL_DETAILS=1 OTEL_LOG_ASSISTANT_RESPONSES=0 \
    PLAYER_AGENT="${PLAYER_AGENT:-player}" "$HERE/players/claude/run-child.sh" "$PT" $((ACTS + 15)) "$PROMPT" --output-format json < /dev/null > claude.json 2> claude.err
else
env -i HOME="$HOME" PATH="$PATH" USER="$USER" LOGNAME="${LOGNAME:-$USER}" TERM="${TERM:-xterm}" DELEGATION_BLOCK=0 PLAYTRACE_ADAPTER_STDERR="$SCR/adapter-stderr.log" \
  CLAUDE_CODE_ENABLE_TELEMETRY=1 OTEL_LOGS_EXPORTER=otlp OTEL_METRICS_EXPORTER=none \
  OTEL_EXPORTER_OTLP_PROTOCOL=http/json OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318 \
  OTEL_LOGS_EXPORT_INTERVAL=1000 OTEL_LOG_TOOL_DETAILS=1 OTEL_LOG_ASSISTANT_RESPONSES=0 \
  claude -p "$PROMPT" --model haiku --max-turns $((ACTS + 15)) --output-format json --tools Bash --allowedTools "Bash($PT:*)" > claude.json 2> claude.err
fi
kill -TERM $COL; wait $COL 2>/dev/null
mkdir -p "$RUN/cycle"; cp claude.json claude.err meta/prompt.txt "$RUN/cycle/" 2>/dev/null; cp agent-otel.jsonl "$RUN/cycle/" 2>/dev/null
"$REAL" act "$RUN" look > "$RUN/cycle/final-look.txt" 2>&1
"$REAL" act "$RUN" quit > "$RUN/cycle/quit.log" 2>&1
"$REAL" agent-ingest "$RUN" --otel "$SCR/agent-otel.jsonl" > "$RUN/cycle/ingest.log" 2>&1; ingest_rc=$?
"$REAL" replay "$RUN" > "$RUN/cycle/replay.log" 2>&1; replay_rc=$?
# verdict + cost: scripts/stage_c/cycle_status.py (INVALID_model / unknown_model / INVALID_replay / INVALID_ingest; cost never 0 when unknown)
python3 -I "$HERE/scripts/stage_c/cycle_status.py" "$RUN" "$ARM" "$CID" "$ingest_rc" "$replay_rc" "${PLAYER_MODEL:-haiku}"
