"""Print the path-based review floor for the committed diff against origin/main."""

from fnmatch import fnmatchcase
from functools import partial
from pathlib import Path
import re
import subprocess
import sys

import yaml

ROOT = Path(__file__).resolve().parents[2]
BASE = "origin/main"
DATA_SUBJECTS = {"account", "member", "personal", "data", "history", "favorites"}
DATA_ACTIONS = {"export", "delete", "deletion", "erase", "purge"}
WORD_BOUNDARY = re.compile(r"[^a-zA-Z0-9]+|(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])")


def matches(pattern, path):
    if not pattern:
        return not path
    if pattern[0] == "**":
        return any(matches(pattern[1:], path[i:]) for i in range(len(path) + 1))
    return bool(path) and fnmatchcase(path[0], pattern[0]) and matches(pattern[1:], path[1:])


def classify(paths, policy):
    if policy["version"] != 2 or policy["default_tier"] != "sensitive":
        return "T0"
    sensitive = [rule.split("/") for rule in policy["tiers"]["sensitive"]]
    ordinary = [rule.split("/") for rule in policy["tiers"]["ordinary"]]
    sensitive_names = set(policy["sensitive_names"])
    for path in paths:
        parts = path.split("/")
        names = {word.lower() for word in WORD_BOUNDARY.split(path)}
        member_data_change = DATA_SUBJECTS & names and DATA_ACTIONS & names
        if set(parts) & {"", ".", ".."} or sensitive_names & names or member_data_change:
            return "T0"
        if any(matches(rule, parts) for rule in sensitive) or not any(matches(rule, parts) for rule in ordinary):
            return "T0"
    return "T1" if paths else "T0"


def main():
    git = partial(subprocess.check_output, cwd=ROOT)
    try:
        # Without rename detection, Git supplies the old and new paths.
        diff = git(["git", "diff", "--name-only", "--no-renames", "-z", f"{BASE}...HEAD", "--"])
        policy = yaml.safe_load(git(["git", "show", f"{BASE}:.github/review-tiers.yml"]))
        print(classify(diff.decode("utf-8").split("\0")[:-1], policy))
    except (OSError, ValueError, TypeError, KeyError, subprocess.CalledProcessError, yaml.YAMLError) as exc:
        print("T0")
        sys.exit(f"Could not classify review paths: {exc}")


if __name__ == "__main__":
    main()
