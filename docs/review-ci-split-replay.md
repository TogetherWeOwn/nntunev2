# Review tiers with CI changes split out

**FLOOR-P3b result. Zero of 47 feature PRs drop from T0 to T1.** The 26 PRs
with both CI and feature paths keep their original feature review floor. Each
split also creates a CI-only PR at T0.

The replay uses the same 50 squash merges as FLOOR-P3, ending at
`6f7821b1e13af600985387af8627a3b34d3afafc`, and the approved tier map from
`16da247935916a241e0d8c3d98396d98d7b02e83`. CI paths are tracked changes under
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

## Reproduce the replay

Run from the repository root with PyYAML installed and both commits available
locally. Fetch either pinned commit from `origin` if it is missing. Use a
checkout with the same classifier as the approved policy commit.

```bash
python3 -I -B - <<'PY'
from collections import Counter
from pathlib import Path
import re
import subprocess

import yaml

sample = "6f7821b1e13af600985387af8627a3b34d3afafc"
policy_commit = "16da247935916a241e0d8c3d98396d98d7b02e83"
ci_prefixes = (".github/workflows/", "ci/")


def git(*args):
    return subprocess.check_output(["git", "--no-replace-objects", *args])


classifier = ".github/scripts/review_tier.py"
source = Path(classifier).read_bytes()
if source != git("show", f"{policy_commit}:{classifier}"):
    raise SystemExit("Use the classifier from the approved policy commit")

# Execute the checked bytes directly to bypass module resolution and bytecode caches.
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
