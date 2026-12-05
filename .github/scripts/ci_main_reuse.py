"""Find full PR CI evidence for a protected main squash."""

import json
import os
import re
import subprocess
import sys

from migrations_base import BaseError, event_sha, git


WORKFLOW = ".github/workflows/ci.yml"
MARKER = "Full PR CI for #{number} tree {tree}"
REPO = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+")


def positive_id(value):
    return type(value) is int and value > 0


def passing_run(repo, head, marker, read):
    endpoint = "actions/workflows/ci.yml/runs"
    query = f"event=pull_request&head_sha={head}&status=success&per_page=5"
    for run in read(f"{endpoint}?{query}")["workflow_runs"]:
        run_id = run["id"]
        if (not positive_id(run_id) or run["head_sha"] != head or run["event"] != "pull_request"
                or run["path"] != WORKFLOW or run["repository"]["full_name"] != repo
                or run["head_repository"]["full_name"] != repo or run["status"] != "completed"
                or run["conclusion"] != "success" or run["run_attempt"] != 1):
            continue
        listing = read(f"actions/runs/{run_id}/attempts/1/jobs?per_page=100")
        jobs = listing["jobs"]
        gates = [job for job in jobs if job["name"] == "ci-ok"]
        if len(jobs) != listing["total_count"] or len(gates) != 1:
            continue
        gate, = gates
        if (gate["run_id"] == run_id and gate["run_attempt"] == 1 and gate["head_sha"] == head
                and gate["status"] == "completed" and gate["conclusion"] == "success"
                and [step["conclusion"] for step in gate["steps"] if step["name"] == marker] == ["success"]):
            return run_id
    return None


def find_evidence(repo, main, before, read, git_read, fetch):
    """Return a receipt, or None when the push needs full CI."""
    main = event_sha(main, "main SHA")
    before = event_sha(before, "push before")
    if not REPO.fullmatch(repo) or git_read("show", "-s", "--format=%P", main) != before:
        return None

    main_tree = event_sha(git_read("rev-parse", f"{main}^{{tree}}"), "main tree")
    pulls = read(f"commits/{main}/pulls?per_page=100")
    if not isinstance(pulls, list) or len(pulls) != 1:
        return None
    pull, = pulls
    number = pull["number"]
    if (not positive_id(number) or not pull["merged_at"] or pull["merge_commit_sha"] != main
            or pull["base"]["ref"] != "main" or pull["base"]["repo"]["full_name"] != repo
            or pull["head"]["repo"]["full_name"] != repo):
        return None

    head = event_sha(pull["head"]["sha"], "merged PR head")
    commit = read(f"git/commits/{head}")
    if commit["sha"] != head:
        return None
    source_tree = event_sha(commit["tree"]["sha"], "PR head tree")
    # The marker is written from the actual PR checkout. Matching it to the
    # final head tree proves the full suite covered the eligible source tree.
    marker = MARKER.format(number=number, tree=source_tree)
    run_id = passing_run(repo, head, marker, read)
    if run_id is None:
        return None

    mode = "reuse"
    if main_tree != source_tree:
        # Compare actual Git trees for scoped coverage. Squash merges need not
        # retain the PR commit locally, and a PR ref may have moved or vanished.
        fetch(head)
        if (git_read("rev-parse", f"{head}^{{tree}}") != source_tree
                or git_read("rev-parse", f"{head}:{WORKFLOW}") !=
                git_read("rev-parse", f"{main}:{WORKFLOW}")):
            return None
        mode = "scoped"
    return dict(mode=mode, source_sha=head, source_tree=source_tree, main_tree=main_tree, run_id=run_id)


def lookup(repo, main, before, read, git_read, fetch):
    try:
        return find_evidence(repo, main, before, read, git_read, fetch)
    except BaseError:
        reason = "Git comparison or SHA validation failed"
    except (KeyError, TypeError, ValueError):
        reason = "GitHub returned malformed evidence"
    except (OSError, subprocess.SubprocessError) as exc:
        reason = f"GitHub API read failed ({type(exc).__name__})"
    print(f"main CI evidence: {reason}; running full CI.", file=sys.stderr)
    return None


def main():
    repo = os.environ["GITHUB_REPOSITORY"]

    def read(path):
        return json.loads(subprocess.check_output(
            ["gh", "api", f"repos/{repo}/{path}"], timeout=12, stderr=subprocess.DEVNULL,
        ))

    def fetch(sha):
        try:
            git(".", "cat-file", "-e", f"{sha}^{{commit}}")
        except BaseError:
            git(".", "fetch", "--no-tags", "--no-recurse-submodules", "origin", sha)

    receipt = lookup(repo, os.environ["GITHUB_SHA"], os.environ["CI_PUSH_BEFORE"], read,
                     lambda *args: git(".", *args), fetch)
    print(f"receipt={json.dumps(receipt, separators=(',', ':'))}")


if __name__ == "__main__":
    main()
