#!/usr/bin/env bash
# One (game, player) cycle: autoplay -> export-imitation -> fork at midpoint -> replay fork -> bundle -> judge -> replay.
# usage: scripts/player_cycle.sh <game-dir> <start> <player-name> <policy> [planner]
# env:   MAX_TIME (game time, default 30s), SEED (0), ASPECT (difficulty), JUDGE (haiku), PLUGINS (plugins/players.toml)
# Prints one JSON line of metrics on stdout; everything else goes to <run>/cycle/*.log.
set -u
[ $# -ge 4 ] || { echo "usage: $0 <game-dir> <start> <player-name> <policy> [planner]" >&2; exit 2; }
GAME=$1 START=$2 PLAYER=$3 POLICY=$4 PLANNER=${5:-}
HERE=$(cd "$(dirname "$0")/.." && pwd)
PT=$HERE/target/release/playtrace
PLUGINS=${PLUGINS:-$HERE/plugins/players.toml}
MAX_TIME=${MAX_TIME:-30s} SEED=${SEED:-0} ASPECT=${ASPECT:-difficulty} JUDGE=${JUDGE:-haiku}
cd "$HERE" || exit 2   # plugins resolve against the plugins file; game dir is always passed by absolute path
case $GAME in /*) ;; *) echo "game-dir must be absolute" >&2; exit 2;; esac

TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
export PLAYTRACE_COST_FILE=$TMP/cost.jsonl; : > "$PLAYTRACE_COST_FILE"

# 1. autoplay (new run). First stdout line is `run <dir>`.
pargs=(--policy "$POLICY" --plugins "$PLUGINS" --max-time "$MAX_TIME" --seed "$SEED" --start "$START")
[ -n "$PLANNER" ] && pargs+=(--planner "$PLANNER")
"$PT" autoplay "$GAME" "${pargs[@]}" > "$TMP/autoplay.log" 2>&1; autoplay_rc=$?
RUN=$(sed -n 's/^run //p' "$TMP/autoplay.log" | head -1)
[ -d "$RUN" ] || { echo "autoplay produced no run (rc $autoplay_rc): $(tail -3 "$TMP/autoplay.log" | tr '\n' ' ')" >&2; exit 1; }
mkdir -p "$RUN/cycle"; cp "$TMP/autoplay.log" "$RUN/cycle/autoplay.log"
PLAYTRACE_COST_PLAY=$(cat "$PLAYTRACE_COST_FILE"); : > "$PLAYTRACE_COST_FILE"   # planner calls only so far

step() { local name=$1; shift; "$@" > "$RUN/cycle/$name.log" 2>&1; echo $?; }

# 2. export-imitation
export_rc=$(step export "$PT" export-imitation "$RUN" --out "$RUN/cycle/imitation")

# 3. fork at midpoint, replay the fork
read -r MID RANGE FRAMES < <(python3 -I "$HERE/scripts/player_cycle_metrics.py" plan "$RUN")
FORK=$RUN-fork$MID
fork_rc=$(step fork "$PT" fork "$RUN" --at "$MID" --out "$FORK")
if [ "$fork_rc" = 0 ]; then fork_replay_rc=$(step fork-replay "$PT" replay "$FORK"); else fork_replay_rc=1; fi

# 4. bundle a short range around the first outcome (frames only when a renderer is configured)
# shellcheck disable=SC2086
bundle_rc=$(step bundle "$PT" bundle "$RUN" "$RANGE" $FRAMES)
BUNDLE=$RUN/bundles/$RANGE

# 5. judge once (haiku via the claude CLI), same range
judge_rc=$(step judge "$PT" judge "$RUN" --aspect "$ASPECT" --judge "$JUDGE" --range "$RANGE" --k 1 --plugins "$PLUGINS")
PLAYTRACE_COST_JUDGE=$(cat "$PLAYTRACE_COST_FILE")

# 6. replay the run itself
replay_rc=$(step replay "$PT" replay "$RUN")

# Cost: local policies and pplx `:free` are $0; a haiku planner/judge is read from the cost sidecar the
# cli plugins write (claude `total_cost_usd`). A haiku call with no recorded cost makes the total unknown.
cost_note=""
sum_cost() { python3 -I -c 'import sys,json;print(sum(json.loads(l)["cost_usd"] for l in sys.stdin if l.strip()))'; }
cost_play=0
case $PLANNER in
  ""|qwen) ;;
  haiku) if [ -n "$PLAYTRACE_COST_PLAY" ]; then cost_play=$(printf '%s\n' "$PLAYTRACE_COST_PLAY" | sum_cost); else cost_play=null; cost_note="planner cost not recorded;"; fi ;;
  *) cost_play=null; cost_note="unknown planner '$PLANNER';" ;;
esac
case $JUDGE in
  haiku) if [ -n "$PLAYTRACE_COST_JUDGE" ]; then cost_judge=$(printf '%s\n' "$PLAYTRACE_COST_JUDGE" | sum_cost); else cost_judge=null; cost_note="$cost_note judge cost not recorded (judge failed or CLI reported none)"; fi ;;
  *) cost_judge=null; cost_note="$cost_note unknown judge" ;;
esac
case $POLICY in llama|kev|laya|pplx) ;; *) cost_play=null; cost_note="$cost_note unknown policy cost" ;; esac

python3 -I - "$TMP/env.json" <<PY
import json,sys
json.dump({"game":"$GAME","player":"$PLAYER","policy":"$POLICY","planner":"$PLANNER","fork":"$FORK","bundle":"$BUNDLE",
 "autoplay_rc":$autoplay_rc,"export_rc":$export_rc,"fork_rc":$fork_rc,"fork_replay_rc":$fork_replay_rc,"bundle_rc":$bundle_rc,
 "judge_rc":$judge_rc,"replay_rc":$replay_rc,"cost_play_usd":$cost_play,"cost_judge_usd":$cost_judge,"cost_note":"$cost_note".strip() or None,
 "autoplay_log":open("$TMP/autoplay.log").read()}, open(sys.argv[1],"w"))
PY
python3 -I "$HERE/scripts/player_cycle_metrics.py" metrics "$RUN" "$TMP/env.json" | tee "$RUN/cycle/metrics.json"
