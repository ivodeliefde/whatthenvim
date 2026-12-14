#!/usr/bin/env bash
# Ranking benchmark: for each "question<TAB>command" in ${QUESTIONS:-tests/questions.tsv}, check whether
# the command shows up in the top result (top1) or the top 3 (top3).
# Usage: bash tests/bench.sh [-v]
cd "$(dirname "$0")/.."
bin=backend/target/release/whatthe
top1=0; top3=0; n=0
while IFS=$'\t' read -r q want; do
  [ -z "$q" ] && continue
  n=$((n + 1))
  rank=$("$bin" --limit 3 "$q" | python3 -c '
import json, sys
want = sys.argv[1].lower()
for i, h in enumerate(json.load(sys.stdin)["results"]):
    if any(c.lower() == want for c in h["commands"]):
        print(i + 1); break
else:
    print(0)' "$want")
  [ "$rank" = 1 ] && top1=$((top1 + 1))
  [ "$rank" != 0 ] && top3=$((top3 + 1))
  if [ "$1" = -v ]; then
    printf '%s %-32s want %-10s ' "$([ "$rank" = 1 ] && echo ok || ([ "$rank" = 0 ] && echo -- || echo "#$rank"))" "$q" "$want"
    "$bin" --limit 1 "$q" | python3 -c 'import json,sys; r=json.load(sys.stdin)["results"]; print(r and (r[0]["question"][:40], r[0]["commands"][:4]))'
  fi
done < ${QUESTIONS:-tests/questions.tsv}
echo "top1 $top1/$n  top3 $top3/$n"
