"""Find full-suite ci.yml evidence for a main push's tree.

A complete first-attempt ci.yml pass uploads `ci-evidence-<tree>` from ci-ok.
A main push may attest instead of re-running when the PR merged as that
commit has such evidence for the same tree from its final head's run. Any
mismatch, missing run or lookup error prints no evidence, so the full suite runs.
"""

import io
import json
import re
import signal
import subprocess
import sys
import zipfile

WORKFLOW = ".github/workflows/ci.yml"
SHA = re.compile(r"[0-9a-f]{40}")


def api(path, raw=False):
    out = subprocess.run(["gh", "api", "--method", "GET", path],
                         capture_output=True, timeout=20, check=True)
    return out.stdout if raw else json.loads(out.stdout)


def evidence(repo, artifact):
    """The tested SHA, tree and PR recorded inside one evidence artifact."""
    archive = zipfile.ZipFile(io.BytesIO(api(f"repos/{repo}/actions/artifacts/{int(artifact['id'])}/zip", raw=True)))
    return dict(line.split("=", 1) for line in archive.read("ci-evidence.txt").decode().split())


def tree(sha):
    out = subprocess.run(["git", "rev-parse", "--verify", f"{sha}^{{tree}}"],
                         capture_output=True, text=True, timeout=20, check=True).stdout.strip()
    if not SHA.fullmatch(out):
        raise ValueError("invalid tree")
    return out


def full_runs(repo, digest):
    """Successful first-attempt same-repo ci.yml runs whose ci-ok recorded this tree."""
    name = f"ci-evidence-{digest}"
    for artifact in api(f"repos/{repo}/actions/artifacts?name={name}&per_page=10")["artifacts"][:10]:
        if artifact.get("name") != name or artifact.get("expired"):
            continue
        run = api(f"repos/{repo}/actions/runs/{int(artifact['workflow_run']['id'])}")
        if not (run.get("path", "").split("@")[0] == WORKFLOW and run.get("conclusion") == "success"
                and run.get("run_attempt") == 1
                and run.get("repository", {}).get("full_name") == repo
                and run.get("head_repository", {}).get("full_name") == repo):
            continue
        # Only ci-ok's full-pass branch uploads evidence; require that step.
        jobs = api(f"repos/{repo}/actions/runs/{int(run['id'])}/jobs?per_page=100")["jobs"]
        if any(job.get("name") == "ci-ok" and any(
                step.get("name") == "Upload full-suite evidence" and step.get("conclusion") == "success"
                for step in job.get("steps", [])) for job in jobs):
            recorded = evidence(repo, artifact)
            if recorded.get("tree") == digest and SHA.fullmatch(recorded.get("tested", "")):
                yield run, recorded


def reuse(repo, sha):
    """Evidence from the final head run of the PR merged as this main commit."""
    digest = tree(sha)
    merged = [pr for pr in api(f"repos/{repo}/commits/{sha}/pulls")
              if pr.get("merge_commit_sha") == sha and pr.get("merged_at")
              and pr.get("base", {}).get("ref") == "main"
              and pr.get("head", {}).get("repo", {}).get("full_name") == repo]
    if len(merged) != 1:
        return None
    head, number = merged[0]["head"]["sha"], str(merged[0]["number"])
    for run, recorded in full_runs(repo, digest):
        if run.get("event") == "pull_request" and run.get("head_sha") == head and recorded.get("pr") == number:
            return {"pr": int(number), "source_head": head, "source_tested": recorded["tested"],
                    "source_run": run["id"], "main_tree": digest, "source_tree": recorded["tree"]}
    return None


def expire(*_):
    raise TimeoutError("evidence lookup deadline")


def main():
    repo, sha = sys.argv[1:]
    # Stay well inside the planner job's deadline; a timeout runs the full suite.
    signal.signal(signal.SIGALRM, expire)
    signal.alarm(90)
    try:
        found = reuse(repo, sha)
    except (OSError, ValueError, KeyError, TypeError, zipfile.BadZipFile, subprocess.SubprocessError) as error:
        print(f"ci-evidence: no evidence ({type(error).__name__})", file=sys.stderr)
        found = None
    print(f"reuse={json.dumps(found, separators=(',', ':')) if found else ''}")


if __name__ == "__main__":
    main()
