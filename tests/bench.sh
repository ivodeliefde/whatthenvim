#!/usr/bin/env bash
# Ranking benchmark. Each line is "question<TAB>command[|alternative]<TAB>category<TAB>dev|holdout"
# (a 2-column "question<TAB>command" file still works). A question is a hit when an
# expected command shows up in the top result (top1) or in the top 3 (top3).
# Usage: bash tests/bench.sh [-v] [--split dev|holdout] [category]
cd "$(dirname "$0")/.."
exec python3 - "$@" <<'PY'
import json, os, subprocess, sys
from concurrent.futures import ThreadPoolExecutor

a = sys.argv[1:]
verbose = "-v" in a
a = [x for x in a if x != "-v"]
split_want = None
if "--split" in a:
    i = a.index("--split")
    split_want = a[i + 1] if i + 1 < len(a) else None
    a = a[:i] + a[i + 2:]
only_cat = a[0] if a else None

rows = []
for line in open(os.environ.get("QUESTIONS", "tests/questions.tsv")):
    p = line.rstrip("\n").split("\t")
    if len(p) < 2 or not p[0]:
        continue
    cat = p[2] if len(p) > 2 else "other"
    split = p[3] if len(p) > 3 else "dev"
    if only_cat and cat != only_cat or split_want and split != split_want:
        continue
    rows.append((p[0], p[1].lower().split("|"), cat))

def run(row):
    q, want, cat = row
    out = subprocess.run(["backend/target/release/whatthe", "--limit", "3", q], capture_output=True, text=True).stdout
    try:
        hits = json.loads(out)["results"]
    except Exception:
        return q, want, cat, 0, None
    rank = next((i + 1 for i, h in enumerate(hits) if any(c.lower() in want or (w.startswith(":set ") and c.lower().startswith(w + "=")) for w in want for c in h["commands"])), 0)
    return q, want, cat, rank, hits[0] if hits else None

with ThreadPoolExecutor(8) as ex:
    res = list(ex.map(run, rows))

for q, want, cat, rank, top in res:
    if verbose:
        tag = "ok" if rank == 1 else (f"#{rank}" if rank else "--")
        got = (top["commands"][:3], top["question"][:40]) if top else None
        print(f"{tag:3} {q[:44]:44} want {'|'.join(want):12} {got}")
cats = sorted({r[2] for r in res})
for c in cats:
    rs = [r[3] for r in res if r[2] == c]
    print(f"  {c:12} top1 {sum(r == 1 for r in rs):2}/{len(rs):<3} top3 {sum(r != 0 for r in rs):2}/{len(rs)}")
print(f"top1 {sum(r[3] == 1 for r in res)}/{len(res)}  top3 {sum(r[3] != 0 for r in res)}/{len(res)}")
PY
