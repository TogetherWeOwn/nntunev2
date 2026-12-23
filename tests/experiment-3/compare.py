"""Compare replay.sh's runs: every answer, field by field and in order, then cost."""
import glob
import json
import statistics
import sys

work = sys.argv[1]


def runs(name):
    return [
        [line.rstrip("\n").split("\t") for line in open(path)]
        for path in sorted(glob.glob(f"{work}/{name}.*.tsv"))
    ]


def percentile(values, share):
    ordered = sorted(values)
    return ordered[min(len(ordered) - 1, int(share * len(ordered)))]


base, new = runs("base"), runs("new")
first = base[0]
wrong, rows, songs = [], 0, 0
for run in base + new:
    for want, got in zip(first, run, strict=True):
        assert want[:2] == got[:2]
        if want[5] != got[5]:
            wrong.append(want[1])
for row in first:
    answer = json.loads(row[5])
    rows += sum(map(len, answer.values()))
    songs += len(answer["tracks"])
print(f"{len(first)} searches, {len(base)} base and {len(new)} new runs, {rows} rows ({songs} songs) an answer set")
print(f"answers that differ from the first base run: {len(wrong)}", *sorted(set(wrong))[:20])

for column, unit, scale in (4, "million instructions", 1e6), (3, "ms of database CPU", 1e3), (2, "ms waited", 1e3):
    print(f"\n{unit}: middle run (lowest to highest run)")
    for share in 0.5, 0.9, 0.95, 0.99, 1:
        cells = []
        for side in base, new:
            each = [percentile([int(r[column]) / scale for r in run], share) for run in side]
            cells.append((statistics.median(each), min(each), max(each)))
        (b, bl, bh), (n, nl, nh) = cells
        name = "worst" if share == 1 else f"p{share * 100:g}"
        print(f"  {name:6} {b:9.1f} ({bl:.1f} to {bh:.1f})  ->  {n:9.1f} ({nl:.1f} to {nh:.1f})  {b / n:5.2f}x")

print("\nmillion instructions by class: median and worst, base -> new")
for kind in dict.fromkeys(r[0] for r in first):
    b, n = ([int(r[4]) / 1e6 for r in side[0] if r[0] == kind] for side in (base, new))
    m = statistics.median
    print(f"  {kind:14}{len(b):4}  {m(b):8.1f} -> {m(n):7.1f}   {max(b):8.1f} -> {max(n):7.1f}")
costs = sorted(((int(n[4]) / int(b[4]), b[1]) for b, n in zip(first, new[0])), reverse=True)
print("\nmost expensive against base:", *(f"{c:.2f} {q}" for c, q in costs[:5]), sep="\n  ")
sys.exit(bool(wrong))
