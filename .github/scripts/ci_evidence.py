"""Find full-suite ci.yml evidence for a tree (main-push reuse, nightly skip).

A complete first-attempt ci.yml pass uploads `ci-evidence-<tree>` from ci-ok.
A main push may attest instead of re-running when the PR merged as that
commit has such evidence for the same tree from its final head's run. Any
mismatch, missing run or lookup error prints no evidence, so the full suite runs.
"""

from datetime import datetime, timedelta, timezone
import json
import re
import subprocess
import sys

WORKFLOW = ".github/workflows/ci.yml"
SHA = re.compile(r"[0-9a-f]{40}")


def api(path):
    out = subprocess.run(["gh", "api", "--method", "GET", path],
                         capture_output=True, text=True, timeout=20, check=True)
    return json.loads(out.stdout)


def tree(sha):
    out = subprocess.run(["git", "rev-parse", "--verify", f"{sha}^{{tree}}"],
                         capture_output=True, text=True, timeout=20, check=True).stdout.strip()
    if not SHA.fullmatch(out):
        raise ValueError("invalid tree")
    return out


def full_runs(repo, digest):
    """Successful first-attempt same-repo ci.yml runs that recorded this tree."""
    name = f"ci-evidence-{digest}"
    for artifact in api(f"repos/{repo}/actions/artifacts?name={name}&per_page=100")["artifacts"]:
        if artifact.get("name") != name or artifact.get("expired"):
            continue
        run = api(f"repos/{repo}/actions/runs/{int(artifact['workflow_run']['id'])}")
        if (run.get("path", "").split("@")[0] == WORKFLOW and run.get("conclusion") == "success"
                and run.get("run_attempt") == 1
                and run.get("repository", {}).get("full_name") == repo
                and run.get("head_repository", {}).get("full_name") == repo):
            yield run


def reuse(repo, sha):
    """Evidence from the final head run of the PR merged as this main commit."""
    digest = tree(sha)
    merged = [pr for pr in api(f"repos/{repo}/commits/{sha}/pulls")
              if pr.get("merge_commit_sha") == sha and pr.get("merged_at")
              and pr.get("base", {}).get("ref") == "main"
              and pr.get("head", {}).get("repo", {}).get("full_name") == repo]
    if len(merged) != 1:
        return None
    head = merged[0]["head"]["sha"]
    for run in full_runs(repo, digest):
        if run.get("event") == "pull_request" and run.get("head_sha") == head:
            return {"source_head": head, "source_run": run["id"], "pr": merged[0]["number"],
                    "main_tree": digest, "source_tree": digest}
    return None


def recent_full_main_run(repo, sha, now):
    """A full push or dispatch run of this exact main commit within a day."""
    since = now - timedelta(hours=24)
    for run in full_runs(repo, tree(sha)):
        created = datetime.fromisoformat(run.get("created_at", "").replace("Z", "+00:00"))
        if (run.get("event") in ("push", "workflow_dispatch") and run.get("head_sha") == sha
                and run.get("head_branch") == "main" and created >= since):
            return True
    return False


def main():
    mode, repo, sha = sys.argv[1:]
    try:
        if mode == "reuse":
            found = reuse(repo, sha)
            print(f"reuse={json.dumps(found, separators=(',', ':')) if found else ''}")
        elif mode == "nightly":
            print(f"main_green={str(recent_full_main_run(repo, sha, datetime.now(timezone.utc))).lower()}")
        else:
            raise SystemExit("usage: ci_evidence.py reuse|nightly REPO SHA")
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        print(f"ci-evidence: no evidence ({type(error).__name__})", file=sys.stderr)
        print("reuse=" if mode == "reuse" else "main_green=false")


if __name__ == "__main__":
    main()
