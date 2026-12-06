"""Find full PR CI evidence for a protected main squash."""

import json
import os
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

from migrations_base import BaseError, event_sha, git


WORKFLOW = ".github/workflows/ci.yml"
REPO = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+")


def passing_run(repo, head, tree, number, last_tested, read, verify, git_read):
    # `last_tested` is the last green-tested main commit: the PR's base must not
    # include main commits whose own CI the shared main slot skipped.
    # Only GitHub-signed certificate fields bind the deployed workflow and run.
    for proof in verify(number, head, tree):
        cert = proof["verificationResult"]["signature"]["certificate"]
        tested = event_sha(cert["sourceRepositoryDigest"], "PR checkout SHA")
        invocation = re.fullmatch(rf"https://github\.com/{re.escape(repo)}/actions/runs/([1-9][0-9]*)/attempts/1",
                                  cert["runInvocationURI"])
        if not invocation or cert["buildSignerDigest"] != tested:
            continue
        commit = read(f"git/commits/{tested}")
        parents = commit["parents"]
        if (commit["sha"] != tested or commit["tree"]["sha"] != tree
                or len(parents) != 2 or parents[1]["sha"] != head):
            continue
        base = event_sha(parents[0]["sha"], "PR checkout base")
        try:
            git_read("merge-base", "--is-ancestor", base, last_tested)
        except BaseError:
            continue
        run_id = int(invocation[1])
        run = read(f"actions/runs/{run_id}/attempts/1")
        if (run["id"] == run_id and run["head_sha"] == head and run["event"] == "pull_request"
                and run["path"] == WORKFLOW and run["run_attempt"] == 1
                and run["status"] == "completed" and run["conclusion"] == "success"):
            return run_id
    return None


def find_evidence(repo, main, before, read, verify, git_read, fetch, last_tested=None):
    """Return a receipt, or None when the push needs full CI."""
    main = event_sha(main, "main SHA")
    before = event_sha(before, "push before")
    last_tested = event_sha(last_tested or before, "last tested main")
    if not REPO.fullmatch(repo) or git_read("show", "-s", "--format=%P", main) != before:
        return None

    main_tree = event_sha(git_read("rev-parse", f"{main}^{{tree}}"), "main tree")
    pulls = read(f"commits/{main}/pulls?per_page=100")
    if not isinstance(pulls, list) or len(pulls) != 1:
        return None
    pull, = pulls
    number = pull["number"]
    if (type(number) is not int or number < 1 or not pull["merged_at"] or pull["merge_commit_sha"] != main
            or pull["base"]["ref"] != "main" or pull["base"]["repo"]["full_name"] != repo
            or pull["head"]["repo"]["full_name"] != repo):
        return None

    head = event_sha(pull["head"]["sha"], "merged PR head")
    fetch(head)
    source_tree = event_sha(git_read("rev-parse", f"{head}^{{tree}}"), "PR head tree")
    run_id = passing_run(repo, head, source_tree, number, last_tested, read, verify, git_read)
    if run_id is None:
        return None

    mode = "reuse" if main_tree == source_tree else "scoped"
    if mode == "scoped" and git_read("rev-parse", f"{head}:{WORKFLOW}") != git_read("rev-parse", f"{main}:{WORKFLOW}"):
        return None
    return dict(mode=mode, source_sha=head, source_tree=source_tree, main_tree=main_tree, run_id=run_id)


def lookup(repo, main, before, read, verify, git_read, fetch, last_tested=None):
    try:
        return find_evidence(repo, main, before, read, verify, git_read, fetch, last_tested)
    except (BaseError, KeyError, TypeError, ValueError, OSError, subprocess.SubprocessError) as exc:
        print(f"main CI evidence lookup failed ({type(exc).__name__}); running full CI.", file=sys.stderr)
    return None


def main():
    repo = os.environ["GITHUB_REPOSITORY"]

    def read(path):
        return json.loads(subprocess.check_output(
            ["gh", "api", f"repos/{repo}/{path}"], timeout=12, stderr=subprocess.DEVNULL,
        ))

    def verify(number, head, tree):
        with TemporaryDirectory() as tmp:
            claim = Path(tmp) / "pr-ci.txt"
            claim.write_text(f"{number} {head} {tree}\n", encoding="ascii")
            return json.loads(subprocess.check_output(
                ["gh", "attestation", "verify", str(claim), "--repo", repo,
                 "--signer-workflow", f"{repo}/{WORKFLOW}", "--source-ref", f"refs/pull/{number}/merge",
                 "--limit", "5", "--format", "json"], timeout=20, stderr=subprocess.DEVNULL,
            ))

    def fetch(sha):
        try:
            git(".", "cat-file", "-e", f"{sha}^{{commit}}")
        except BaseError:
            git(".", "fetch", "--no-tags", "--no-recurse-submodules", "origin", sha)

    receipt = lookup(repo, os.environ["GITHUB_SHA"], os.environ["CI_PUSH_BEFORE"], read, verify,
                     lambda *args: git(".", *args), fetch, os.environ.get("CI_MAIN_TESTED_BASE") or None)
    print(f"receipt={json.dumps(receipt, separators=(',', ':'))}")


if __name__ == "__main__":
    main()
