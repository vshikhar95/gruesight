#!/usr/bin/env bash
# Run one built-in tool-loop player (`playtrace play`) and print ONE Claude-shaped result JSON on stdout, whatever happens to play.
# usage: run-child.sh <max-turns> <prompt> --output-format json      (extra args after the prompt are ignored)
# env: PLAYTRACE_BIN, PLAYTRACE_RUN (+ the binding play reads itself: PLAYTRACE_GAME, ROLE, NOTEBOOK, MEMORY_WRITE, ...), PLAYTRACE_MODEL,
#      PLAYTRACE_PROVIDER (openrouter|local), PLAYTRACE_BASE_URL (optional), PLAYTRACE_MAX_COST_USD, PLAYTRACE_ALLOW_PAID (1 or empty),
#      PLAYTRACE_KEY_ENV=OPENROUTER_API_KEY + PLAYTRACE_KEY_FD=<fd> (openrouter: the key's value is read from that fd, exported for play, never echoed or logged;
#      an already-exported OPENROUTER_API_KEY still works for direct use).
set -u
[ $# -ge 2 ] || { echo "usage: run-child.sh <max-turns> <prompt> --output-format json" >&2; exit 2; }
HERE=$(cd "$(dirname "$0")" && pwd); TURNS=$1 PROMPT=$2
[ -x "${PLAYTRACE_BIN:-}" ] || { echo "run-child.sh: PLAYTRACE_BIN must name the playtrace binary" >&2; exit 2; }
for v in PLAYTRACE_BIN PLAYTRACE_RUN PLAYTRACE_MODEL PLAYTRACE_PROVIDER PLAYTRACE_MAX_COST_USD; do
  [ -n "${!v:-}" ] || { echo "run-child.sh: $v is not set" >&2; exit 2; }
done
case $PLAYTRACE_PROVIDER in openrouter | local) ;; *) echo "run-child.sh: PLAYTRACE_PROVIDER must be openrouter or local" >&2; exit 2 ;; esac
if [ -n "${PLAYTRACE_KEY_FD:-}" ]; then   # the relay hands the key on an inherited fd, never in an argv
  case $PLAYTRACE_KEY_FD in [0-9] | [0-9][0-9]) ;; *) echo "run-child.sh: PLAYTRACE_KEY_FD must be a small number" >&2; exit 2 ;; esac
  [ "${PLAYTRACE_KEY_ENV:-}" = OPENROUTER_API_KEY ] || { echo "run-child.sh: PLAYTRACE_KEY_ENV must be OPENROUTER_API_KEY" >&2; exit 2; }
  KEYVAL=""; eval "IFS= read -r KEYVAL <&$PLAYTRACE_KEY_FD" 2> /dev/null; eval "exec $PLAYTRACE_KEY_FD<&-"   # no trailing newline: read fails at EOF but the variable is set
  [ -n "$KEYVAL" ] || { echo "run-child.sh: the key on fd $PLAYTRACE_KEY_FD is empty" >&2; exit 2; }
  export OPENROUTER_API_KEY=$KEYVAL; unset KEYVAL PLAYTRACE_KEY_FD PLAYTRACE_KEY_ENV
fi
# play runs from an empty folder under a per-user private parent (mode 700, ours, not a symlink), never directly in shared /tmp.
BASE=$(cd "${TMPDIR:-/tmp}" && pwd -P) || exit 2
ME=$(id -u); PRIV=$BASE/playtrace-$ME
mkdir -m 700 "$PRIV" 2> /dev/null
OWNER=$(stat -c %u "$PRIV" 2> /dev/null || stat -f %u "$PRIV" 2> /dev/null)   # GNU first: GNU `stat -f` prints to stdout before failing
{ [ -d "$PRIV" ] && [ ! -L "$PRIV" ] && [ "$OWNER" = "$ME" ]; } || { echo "run-child.sh: $PRIV is not a real directory owned by uid $ME: refusing" >&2; exit 2; }
chmod 700 "$PRIV" || exit 2
CWD=$(mktemp -d "$PRIV/toolloop.XXXXXX") || exit 2
RUN=$(cd "$PLAYTRACE_RUN" && pwd -P) || exit 2; export PLAYTRACE_RUN=$RUN; mkdir -p "$RUN/cycle"
BEFORE=$(python3 -I "$HERE/result.py" count "$RUN"); RC=1
emit() { python3 -I "$HERE/result.py" result "$RUN" "$PLAYTRACE_PROVIDER" "$RC" "$BEFORE"; rm -rf "$CWD"; }
trap emit EXIT
ARGS=(play --provider "$PLAYTRACE_PROVIDER" --model "$PLAYTRACE_MODEL" --max-turns "$TURNS" --max-acts "$(python3 -I "$HERE/result.py" budget "$RUN")" --max-cost-usd "$PLAYTRACE_MAX_COST_USD")
[ -z "${PLAYTRACE_BASE_URL:-}" ] || ARGS+=(--base-url "$PLAYTRACE_BASE_URL")
[ "${PLAYTRACE_ALLOW_PAID:-}" != 1 ] || ARGS+=(--allow-paid)
ARGS+=(--prompt "$PROMPT")
cd "$CWD" && "$PLAYTRACE_BIN" "${ARGS[@]}" > "$RUN/cycle/play.out" 2> "$RUN/cycle/play.err"
RC=$?
exit 0
