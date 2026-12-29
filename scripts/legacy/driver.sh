#!/usr/bin/env bash
# Stage C driver: runs cycles one at a time (the collector ports are fixed), checks the cost ledger before each launch.
# usage: driver.sh <bases-file> <ledger.jsonl> <cap-usd> <arm:seed> ...      (bases-file lines: "ARM SEED RUN TICK")
# The game dir is GAME_DIR, else the run's own (<game>/runs/<id>).
set -u
HERE=$(cd "$(dirname "$0")" && pwd); BASES=$1 LEDGER=$2 CAP=$3; shift 3
touch "$LEDGER"
for spec in "$@"; do
  total=$(python3 -I -c 'import sys,json
rows=[json.loads(l) for l in open(sys.argv[1]) if l.strip()]
bad=[r.get("run") for r in rows if not isinstance(r.get("cost"),(int,float))]
assert not bad, "ledger rows without a cost (spend unknown): %s" % bad
print(sum(r["cost"] for r in rows))' "$LEDGER") || { echo "STOP: cannot total the ledger $LEDGER (unreadable or a row without a cost); the cap is unchecked" >&2; exit 1; }
  if python3 -I -c 'import sys;sys.exit(0 if float(sys.argv[1])>=float(sys.argv[2]) else 1)' "$total" "$CAP"; then echo "STOP: total $total >= cap $CAP before $spec"; exit 0; fi
  arm=${spec%%:*} seed=${spec##*:}
  read -r _ _ run tick < <(awk -v a="$arm" -v s="$seed" '$1==a&&$2==s' "$BASES")
  [ -n "${run:-}" ] || { echo "no base for $spec" >&2; continue; }
  game=${GAME_DIR:-$(dirname "$(dirname "$run")")}
  line=$("$HERE/cycle.sh" "$game" "$arm" "$run" "$tick" "$seed${CIDX:-}" | tail -1)
  case $line in '{'*) echo "$line" >> "$LEDGER";; *) echo "cycle $spec failed: $line" >&2;; esac
  case $line in *'"status": "ok"'*) ;; '{'*) echo "NOT OK $spec (excluded from analysis, cost still counts): $line" >&2;; esac
  case $line in *'"status": "INVALID'*) echo "INVALID $spec (a non-player model ran; excluded from analysis, cost still counts): $line" >&2;; esac
  echo "done $spec: $line"
done
