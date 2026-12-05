# Review tiers with CI changes split out

**FLOOR-P3b result. Splitting `.github/workflows/` and `ci/` lowers the
review floor for zero of 47 feature PRs.** The 26 PRs with both CI and
feature paths keep their original feature review floor. Each split also
creates a CI-only PR at T0.

The replay uses the same 50 squash merges as FLOOR-P3, ending at
`6f7821b1e13af600985387af8627a3b34d3afafc`, and the tier map from #2743, merged
as `26aa793cdc74a8e8ae66a6bc25e9e8f2efad0178`. CI paths are tracked changes under
`.github/workflows/` or `ci/`. Each original PR contributes at most one feature
portion and one CI portion. The replay counts both sides of renames and uses the
repository classifier on each portion and on the original PR.

| Measure | Count |
| --- | ---: |
| Original PRs | 50 |
| Original PRs touching CI paths | 29 |
| CI-only originals | 3 |
| Feature PRs after splitting | 47 |
| Feature PRs at T0 after splitting | 46 |
| Feature PRs at T1 after splitting | 1 |
| Feature PRs that move from T0 to T1 | 0 |
| Additional T0 CI PRs from splitting | 26 |

These are path floors. Content-based escalation still applies to each portion.
Using `(".github/", "ci/")` for `ci_prefixes` gives one T0-to-T1 drop, for the
documentation portion of #2719 after splitting out its bundle-budget scripts.

## Reproduce the replay

Run from the repository root with PyYAML installed and both commits available
locally. Fetch `main` from `origin` if either pinned commit is missing.

```bash
python3 -I -B - <<'PY'
from collections import Counter
import re
import subprocess

import yaml

sample = "6f7821b1e13af600985387af8627a3b34d3afafc"
policy_commit = "26aa793cdc74a8e8ae66a6bc25e9e8f2efad0178"
ci_prefixes = (".github/workflows/", "ci/")


def git(*args):
    return subprocess.check_output(["git", "--no-replace-objects", *args])


classifier = ".github/scripts/review_tier.py"
# Load the classifier directly from the pinned commit so local files cannot shadow it.
source = git("show", f"{policy_commit}:{classifier}")
module = {"__name__": "review_tier"}
exec(compile(source, classifier, "exec"), module)
classify = module["classify"]

policy = yaml.safe_load(git("show", f"{policy_commit}:.github/review-tiers.yml"))
history = git("log", "--first-parent", "-n", "50", "--format=%H%x09%P%x09%s", sample).decode("utf-8")
numbers = set()
counts = Counter()
downgraded = []
for line in history.splitlines():
    commit, parent, title = line.split("\t", 2)
    match = re.search(r"\(#(\d+)\)$", title)
    if len(parent.split()) != 1 or not match or match[1] in numbers:
        raise SystemExit(f"Expected a distinct squash-merged PR at {commit}")
    numbers.add(match[1])
    changed = git("diff", "--name-only", "--no-renames", "-z", parent, commit, "--")
    paths = changed.decode("utf-8").split("\0")[:-1]
    ci = [path for path in paths if path.startswith(ci_prefixes)]
    feature = [path for path in paths if not path.startswith(ci_prefixes)]
    if ci:
        counts["touches_ci"] += 1
        if not feature:
            counts["ci_only"] += 1
        elif classify(ci, policy) == "T0":
            counts["additional_t0_ci"] += 1
    if feature:
        feature_tier = classify(feature, policy)
        counts[f"feature_{feature_tier}"] += 1
        if classify(paths, policy) == "T0" and feature_tier == "T1":
            downgraded.append(match[1])

if len(numbers) != 50:
    raise SystemExit("Expected 50 distinct squash-merged PRs")
print(f"Original PRs: {len(numbers)}")
print(f"Touching CI: {counts['touches_ci']} ({counts['ci_only']} CI only)")
print(f"Feature PRs: {counts['feature_T0']} T0, {counts['feature_T1']} T1")
print(f"T0 to T1: {len(downgraded)} ({', '.join(downgraded) or 'none'})")
print(f"Additional T0 CI PRs: {counts['additional_t0_ci']}")
PY
```
