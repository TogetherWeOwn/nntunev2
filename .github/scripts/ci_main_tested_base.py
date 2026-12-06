"""Find the last main commit whose push CI passed, the base for every main push.

Main pushes share one CI concurrency slot, so a newer push replaces a waiting
run and some main commits never get their own run. Per-push gates (migration
gate, workflow SHA ratchet, changed-lines mutation, docs links) must then
compare against the last main commit CI actually passed, not the previous
commit. Walk the first-parent chain from the push's `before` and return the
newest commit with a successful ci.yml push run on main. Fail closed: an API error
or no green commit in the window emits nothing and exits 2.
"""

import json
import os
import re
import subprocess
import sys

from migrations_base import BaseError, event_sha, git


WORKFLOW = ".github/workflows/ci.yml"
WINDOW = 200
PAGES = 5
# Only push runs: schedule and dispatch runs compare main with itself, so
# their per-push gates check an empty range.
EVENTS = {"push"}
REPO = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+")


def green_shas(repo, read):
    """Head SHAs with a successful ci.yml run on main in this repository."""
    green = set()
    for page in range(1, PAGES + 1):
        body = read(f"actions/workflows/ci.yml/runs?branch=main&status=success&per_page=100&page={page}")
        runs = body.get("workflow_runs") if isinstance(body, dict) else None
        if not isinstance(runs, list):
            raise ValueError("invalid workflow run listing")
        for run in runs:
            if not isinstance(run, dict) or not isinstance(run.get("head_repository") or {}, dict):
                raise ValueError("invalid workflow run entry")
            head_repo = run.get("head_repository") or {}
            if (run.get("path") == WORKFLOW and run.get("head_branch") == "main"
                    and run.get("event") in EVENTS and run.get("status") == "completed"
                    and run.get("conclusion") == "success" and head_repo.get("full_name") == repo):
                green.add(event_sha(run.get("head_sha"), "green run head"))
        if len(runs) < 100:
            break
    return green


def tested_base(repo, before, read, git_read):
    """Return the newest green first-parent ancestor of `before` (inclusive)."""
    if not REPO.fullmatch(repo):
        raise BaseError("invalid repository name")
    before = event_sha(before, "push before")
    chain = git_read("rev-list", "--first-parent", f"--max-count={WINDOW}", before).split()
    green = green_shas(repo, read)
    for sha in chain:
        if sha in green:
            return sha
    raise BaseError(f"no green CI run on main in the last {len(chain)} first-parent commits")


def main():
    repo = os.environ.get("GITHUB_REPOSITORY", "")
    before = os.environ.get("CI_PUSH_BEFORE", "")
    if before == "0" * 40:
        print("ci-main-base: branch creation has no previous main commit", file=sys.stderr)
        return 0

    def read(path):
        return json.loads(subprocess.check_output(
            ["gh", "api", f"repos/{repo}/{path}"], timeout=20, stderr=subprocess.DEVNULL,
        ))

    try:
        base = tested_base(repo, before, read, lambda *args: git(".", *args))
    except (BaseError, KeyError, TypeError, ValueError, OSError, subprocess.SubprocessError) as exc:
        print(f"ci-main-base: cannot find the last green-tested main commit ({exc}). "
              "Re-run this job once the API answers, or re-run the newest cancelled or failed "
              "main ci run so an ancestor is green.", file=sys.stderr)
        return 2
    print(f"ci-main-base: last green-tested main commit {base} (push before {before})", file=sys.stderr)
    print(f"base={base}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
