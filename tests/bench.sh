#!/usr/bin/env bash
# Ranking benchmark. Each line is "question<TAB>command[|alternative]<TAB>category<TAB>dev|holdout"
# with an optional 5th column, the editor context passed as --context (e.g. terminal).
# (a 2-column "question<TAB>command" file still works). A question is a hit when an
# expected command shows up in the top result (top1) or in the top 3 (top3).
#
# Usage: bash tests/bench.sh [-v] [--split dev|holdout] [--save FILE] [--compare FILE] [category]
#   --save FILE     write the per-question hits, for a later --compare
#   --compare FILE  paired bootstrap (top1 and top3) of this run against a saved one: a difference is only real
#                   when its 95% interval excludes 0 (the set is small enough that +-1 question
#                   is noise)
cd "$(dirname "$0")/.."
exec python3 - "$@" <<'PY'
import json, os, random, subprocess, sys
from concurrent.futures import ThreadPoolExecutor

a = sys.argv[1:]
verbose = "-v" in a
a = [x for x in a if x != "-v"]
opts = {}
for flag in ("--split", "--save", "--compare"):
    if flag in a:
        i = a.index(flag)
        opts[flag] = a[i + 1] if i + 1 < len(a) else None
        a = a[:i] + a[i + 2:]
only_cat = a[0] if a else None

rows = []
for line in open(os.environ.get("QUESTIONS", "tests/questions.tsv")):
    p = line.rstrip("\n").split("\t")
    if len(p) < 2 or not p[0]:
        continue
    cat = p[2] if len(p) > 2 else "other"
    split = p[3] if len(p) > 3 else "dev"
    context = p[4] if len(p) > 4 else ""
    if only_cat and cat != only_cat or opts.get("--split") and split != opts["--split"]:
        continue
    rows.append((p[0], p[1].lower().split("|"), cat, context))

def run(row):
    q, want, cat, context = row
    args = ["backend/target/release/whatthe", "--limit", "3"]
    if context:
        args += ["--context", context]
    out = subprocess.run(args + [q], capture_output=True, text=True).stdout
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

def interval(flags, n=4000):
    """95% bootstrap interval of the mean of 0/1 flags, resampling questions."""
    k = len(flags)
    means = sorted(sum(random.choices(flags, k=k)) / k for _ in range(n))
    return means[int(0.025 * n)], means[int(0.975 * n)]

def line(label, flags):
    lo, hi = interval(flags)
    print(f"{label} {sum(flags)}/{len(flags)} {100*sum(flags)/len(flags):.1f}% "
          f"(95% {100*lo:.0f}-{100*hi:.0f}%)")

line("top1", [r[3] == 1 for r in res])
line("top3", [r[3] != 0 for r in res])

if opts.get("--save"):
    json.dump({r[0]: [r[3] == 1, r[3] != 0] for r in res}, open(opts["--save"], "w"))

if opts.get("--compare"):
    old = json.load(open(opts["--compare"]))
    for metric, idx in (("top1", 0), ("top3", 1)):
        pairs = [(old[r[0]][idx], (r[3] == 1, r[3] != 0)[idx]) for r in res if r[0] in old]
        # paired: the same questions, so only the difference per question matters
        diffs = [int(new) - int(before) for before, new in pairs]
        k = len(diffs)
        means = sorted(sum(random.choices(diffs, k=k)) / k for _ in range(4000))
        lo, hi = means[int(0.025 * 4000)], means[int(0.975 * 4000)]
        verdict = "real" if lo > 0 or hi < 0 else "noise"
        print(f"vs {opts['--compare']}: {metric} {100*sum(diffs)/k:+.1f} pts "
              f"(95% {100*lo:+.1f} to {100*hi:+.1f}, n={k}) -> {verdict}")
PY
