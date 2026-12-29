#!/usr/bin/env bash
# Haiku (claude CLI) plays one game through `playtrace new` / `act`, traced via the OTel Collector (README "Agent traces"),
# then ingest, agent-timeline, export-imitation, fork, bundle, judge, replay. Prints one JSON line of metrics.
# usage: scripts/agent_cycle.sh <abs game-dir> <start>      env: ACTS (25), ASPECT (difficulty), JUDGE (haiku), SCRATCH,
#        BASE=<run>@<tick> (optional): start from a fork of that run at that tick (a reusable post-intro start, README "Post-intro start")
#        instead of `new`; <run> is a run dir, or a run id under <game-dir>/runs. <start> is then unused.
set -u
GAME=$1 START=$2
HERE=$(cd "$(dirname "$0")/.." && pwd)
PT=$HERE/target/release/playtrace
ACTS=${ACTS:-25} ASPECT=${ASPECT:-difficulty} JUDGE=${JUDGE:-haiku}
PLUGINS=$HERE/plugins/players.toml
SCR=$(mktemp -d "${SCRATCH:-${TMPDIR:-/tmp}}/agent-cycle.XXXXXX")   # empty dir, not a game repo
cd "$SCR" || exit 2
before=$(ls -d "$GAME"/runs/* 2>/dev/null | sort)
BASE=${BASE:-}
if [ -n "$BASE" ]; then
  BASE_RUN=${BASE%@*} BASE_TICK=${BASE##*@}
  [ -d "$BASE_RUN" ] || BASE_RUN=$GAME/runs/$BASE_RUN
  [ "$BASE_TICK" != "$BASE" ] || { echo "BASE must be <run>@<tick>" >&2; exit 2; }
  START_RUN=$("$PT" fork "$BASE_RUN" --at "$BASE_TICK" | sed -n 's/^run //p')
  [ -d "$START_RUN" ] || { echo "fork of $BASE failed" >&2; exit 2; }
fi

"$HERE/tools/otelcol/otelcol" --config "$HERE/otel/collector.yaml" > collector.log 2>&1 & COL=$!
trap 'kill $COL 2>/dev/null' EXIT
python3 -I -c 'import socket,time
for _ in range(50):
    try: socket.create_connection(("127.0.0.1",4318),0.2).close(); break
    except OSError: time.sleep(0.2)'

if [ -n "$BASE" ]; then
  OPEN="The run already exists, past the intro: $START_RUN (do not run 'new'). Start with: $PT act $START_RUN look
It prints the current perception."
else
  OPEN="Start with: $PT new $GAME --start $START
It prints 'run <dir>' and the first perception."
fi
PROMPT="You are playing a video game through the playtrace CLI at $PT. $OPEN The game is frozen between commands. Advance it with: $PT act <run-dir> <command>
where <command> is hold <button>... <ticks>, wait <ticks>, wait-until <kind>, look, or help. Run 'act <run-dir> help' once to see the commands and the buttons you can hold.
Play about $ACTS act commands, trying to make progress in the game (finish the objective, clear challenges, survive). Read each result before choosing the next command. Run exactly one playtrace command per tool call. Do not use any other program. When done, reply with one sentence on how far you got."
env -i HOME="$HOME" PATH="$PATH" USER="$USER" LOGNAME="${LOGNAME:-$USER}" TERM="${TERM:-xterm}" \
  CLAUDE_CODE_ENABLE_TELEMETRY=1 OTEL_LOGS_EXPORTER=otlp OTEL_METRICS_EXPORTER=none \
  OTEL_EXPORTER_OTLP_PROTOCOL=http/json OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318 \
  OTEL_LOGS_EXPORT_INTERVAL=1000 OTEL_LOG_TOOL_DETAILS=1 OTEL_LOG_ASSISTANT_RESPONSES=0 \
  claude -p "$PROMPT" --model haiku --max-turns 40 --output-format json --allowedTools "Bash($PT:*)" > claude.json 2> claude.err
kill -TERM $COL; wait $COL 2>/dev/null   # SIGTERM flushes the file exporter

RUN=$(comm -13 <(printf '%s\n' "$before") <(ls -d "$GAME"/runs/* | sort) | head -1)
[ -d "$RUN" ] || { echo "agent created no run (see $SCR/claude.err)" >&2; exit 1; }
mkdir -p "$RUN/cycle"; cp claude.json "$RUN/cycle/claude.json"
step() { local name=$1; shift; "$@" > "$RUN/cycle/$name.log" 2>&1; echo $?; }

"$PT" act "$RUN" quit > "$RUN/cycle/quit.log" 2>&1
ingest_rc=$(step ingest "$PT" agent-ingest "$RUN" --otel "$SCR/agent-otel.jsonl")
timeline_rc=$(step timeline "$PT" project "$RUN" agent-timeline)
export_rc=$(step export "$PT" export-imitation "$RUN" --out "$RUN/cycle/imitation")
read -r MID RANGE FRAMES < <(python3 -I "$HERE/scripts/player_cycle_metrics.py" plan "$RUN")
FORK=$RUN-fork$MID
fork_rc=$(step fork "$PT" fork "$RUN" --at "$MID" --out "$FORK")
if [ "$fork_rc" = 0 ]; then fork_replay_rc=$(step fork-replay "$PT" replay "$FORK"); else fork_replay_rc=1; fi
# shellcheck disable=SC2086
bundle_rc=$(step bundle "$PT" bundle "$RUN" "$RANGE" $FRAMES)
export PLAYTRACE_COST_FILE=$SCR/judge-cost.jsonl; : > "$PLAYTRACE_COST_FILE"
cd "$HERE" && judge_rc=$(step judge "$PT" judge "$RUN" --aspect "$ASPECT" --judge "$JUDGE" --range "$RANGE" --k 1 --plugins "$PLUGINS")
cost_judge=$(python3 -I -c 'import sys,json;l=[json.loads(x)["cost_usd"] for x in open(sys.argv[1]) if x.strip()];print(sum(l) if l else "null")' "$PLAYTRACE_COST_FILE")
replay_rc=$(step replay "$PT" replay "$RUN")

python3 -I - "$SCR/env.json" <<PY
import json,sys
json.dump({"game":"$GAME","fork":"$FORK","bundle":"$RUN/bundles/$RANGE","ingest_rc":$ingest_rc,"timeline_rc":$timeline_rc,"export_rc":$export_rc,
 "fork_rc":$fork_rc,"fork_replay_rc":$fork_replay_rc,"bundle_rc":$bundle_rc,"judge_rc":$judge_rc,"replay_rc":$replay_rc,"cost_judge_usd":$cost_judge}, open(sys.argv[1],"w"))
PY
cp "$SCR/agent-otel.jsonl" "$RUN/cycle/agent-otel.jsonl" 2>/dev/null
python3 -I "$HERE/scripts/player_cycle_metrics.py" agent "$RUN" "$SCR/env.json" | tee "$RUN/cycle/metrics.json"
