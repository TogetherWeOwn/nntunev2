"""Compare replay.sh's runs with the first version's first one: every answer, field by field and in order, then cost."""
import json
import statistics
import sys
from collections import Counter
from pathlib import Path
from typing import cast

work, rounds, names = sys.argv[1], int(sys.argv[2]), sys.argv[3:]
runs = {name: [[line.rstrip("\n").split("\t") for line in Path(f"{work}/{name}.{i}.tsv").read_text().splitlines()]
               for i in range(1, rounds + 1)] for name in names}
base = names[0]
first = runs[base][0]


def percentile(values: list[float], share: float):
    ordered = sorted(values)
    return ordered[min(len(ordered) - 1, int(share * len(ordered)))]


def rows(line: list[str]) -> int:
    return sum(map(len, cast(dict[str, list[object]], json.loads(line[5])).values()))


songs = sum(len(cast(dict[str, list[object]], json.loads(line[5]))["tracks"]) for line in first)
print(f"{len(first)} searches, {rounds} runs of each version, {sum(map(rows, first))} rows ({songs} songs) an answer set")
failed = False
for name in names:
    wrong: dict[str, tuple[str, int, int]] = {}
    for run in runs[name]:
        for want, got in zip(first, run, strict=True):
            assert want[:2] == got[:2]
            if want[5] != got[5]:
                wrong[want[1]] = want[0], rows(want), rows(got)
    failed |= bool(wrong)
    print(f"{name}: {len(wrong)} answers differ from {base}'s first run")
    if wrong:
        print("  by class:", ", ".join(f"{kind} {n}" for kind, n in Counter(k for k, *_ in wrong.values()).items()))
        print(f"  rows in those answers: {sum(w for _, w, _ in wrong.values())} from {base}, "
              f"{sum(g for *_, g in wrong.values())} from {name}")
        print("  such as", *list(wrong)[:3], sep="\n    ")

for column, unit, scale in (4, "million instructions", 1e6), (3, "ms of database CPU", 1e3), (2, "ms waited", 1e3):
    print(f"\n{unit}: middle run (lowest to highest run), gain over {base}")
    for share in 0.5, 0.9, 0.95, 0.99, 1:
        cells: list[tuple[float, str]] = []
        for name in names:
            each = [percentile([int(r[column]) / scale for r in run], share) for run in runs[name]]
            middle = statistics.median(each)
            gain = f" {cells[0][0] / middle:.2f}x" if cells else ""
            cells.append((middle, f"{name} {middle:.1f} ({min(each):.1f} to {max(each):.1f}){gain}"))
        print(f"  {'worst' if share == 1 else f'p{share * 100:g}':6}", "   ".join(text for _, text in cells))

print(f"\nmillion instructions by class, median and worst: {', '.join(names)}")
for kind in dict.fromkeys(r[0] for r in first):
    costs = [[int(r[4]) / 1e6 for r in runs[name][0] if r[0] == kind] for name in names]
    print(f"  {kind:14}{len(costs[0]):4}  ", " -> ".join(f"{statistics.median(c):.1f}" for c in costs),
          "  ", " -> ".join(f"{max(c):.1f}" for c in costs))
for name in names[1:]:
    more = sorted((((int(n[4]) - int(b[4])) / 1e6, b[1]) for b, n in zip(first, runs[name][0])), reverse=True)
    worse = [m for m, _ in more if m > 0]
    print(f"\n{name}: {len(worse)} searches cost more than {base}, by {statistics.mean(worse or [0]):.0f} million on average",
          *(f"{m:.0f} {q}" for m, q in more[:3]), sep="\n  ")
sys.exit(failed)
