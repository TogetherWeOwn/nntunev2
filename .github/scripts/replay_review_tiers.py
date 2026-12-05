"""Compare the map at a main snapshot with the working-tree map on merged PRs."""

import argparse
from collections import Counter
from pathlib import Path
import re
import subprocess

import yaml

from review_tier import classify

ROOT = Path(__file__).resolve().parents[2]
MAP = ".github/review-tiers.yml"
SQUASH_TITLE = re.compile(r"\(#(\d+)\)$")


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT).decode("utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", default="origin/main", help="Main snapshot and old map")
    parser.add_argument("--limit", type=int, default=50, help="Number of squash-merged PRs")
    args = parser.parse_args()
    if args.limit < 1:
        parser.error("--limit must be positive")

    base = git("rev-parse", "--verify", f"{args.base}^{{commit}}").strip()
    old = yaml.safe_load(git("show", f"{base}:{MAP}"))
    proposed = yaml.safe_load((ROOT / MAP).read_text())
    commits = git("log", "--first-parent", "-n", str(args.limit), "--format=%H %P%x09%s", base).splitlines()
    merges = []
    for line in commits:
        ancestry, title = line.split("\t", 1)
        match = SQUASH_TITLE.search(title)
        if not match or len(ancestry.split()) != 2:
            parser.error(f"Cannot identify a squash-merged PR for {ancestry.split()[0]}")
        sha, parent = ancestry.split()
        paths = git("diff", "--name-only", "--no-renames", "-z", parent, sha, "--").split("\0")[:-1]
        merges.append((match[1], paths))
    if len(merges) != args.limit or len({number for number, _ in merges}) != args.limit:
        parser.error("Main snapshot does not contain the requested number of distinct squash merges")

    counts = Counter()
    print(f"Main snapshot {base}, path floors for {len(merges)} merged PRs")
    print("PR\tOld\tProposed\tPaths requiring T0 under proposed map")
    for number, paths in merges:
        before, after = classify(paths, old), classify(paths, proposed)
        counts[before, after] += 1
        sensitive = [path for path in paths if classify([path], proposed) == "T0"]
        print(f"#{number}\t{before}\t{after}\t{', '.join(sensitive) or '—'}")

    old_t0 = sum(n for (before, _), n in counts.items() if before == "T0")
    new_t0 = sum(n for (_, after), n in counts.items() if after == "T0")
    total = len(merges)
    print(f"T0 share {old_t0}/{total} ({old_t0/total:.0%}) → {new_t0}/{total} ({new_t0/total:.0%})")
    print(f"Reviewers saved per PR at the path floor: {(old_t0 - new_t0)/total:.2f}")
    print("Content that crosses a security boundary or weakens a gate can raise T1 to T0.")


if __name__ == "__main__":
    main()
