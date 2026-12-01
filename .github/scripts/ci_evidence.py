"""Find full-suite ci.yml evidence for a main push's tree.

A complete first-attempt ci.yml pass attests the subject `subject(tree)` from
ci-ok (actions/attest-build-provenance). Its Sigstore certificate is issued from
GitHub's OIDC token, so the source commit and run attempt in it are signed by
GitHub, not written by the workflow. When that commit's tree equals this main
commit's tree, the run used this commit's own ci.yml, so the record conditions
and the run's result are trustworthy. Nothing in the statement or any artifact
is trusted. Any mismatch, failed verification or lookup error prints no
evidence, so the full suite runs.
"""

import json
import re
import signal
import subprocess
import sys
import tempfile

WORKFLOW = ".github/workflows/ci.yml"
SHA = re.compile(r"[0-9a-f]{40}")


def subject(digest):
    return f"nntunev2 ci-evidence tree={digest}\n"


def api(path):
    out = subprocess.run(["gh", "api", "--method", "GET", path],
                         capture_output=True, timeout=20, check=True)
    return json.loads(out.stdout)


def certificates(repo, digest):
    """Verified signing certificates of ci.yml attestations for this tree's subject."""
    with tempfile.NamedTemporaryFile("w", suffix=".txt") as handle:
        handle.write(subject(digest))
        handle.flush()
        out = subprocess.run(["gh", "attestation", "verify", handle.name, "--repo", repo, "--format", "json",
                              "--signer-workflow", f"{repo}/{WORKFLOW}", "--limit", "30"],
                             capture_output=True, timeout=60, check=True)
    return [entry["verificationResult"]["signature"]["certificate"] for entry in json.loads(out.stdout)]


def tree(sha):
    out = subprocess.run(["git", "rev-parse", "--verify", f"{sha}^{{tree}}"],
                         capture_output=True, text=True, timeout=20, check=True).stdout.strip()
    if not SHA.fullmatch(out):
        raise ValueError("invalid tree")
    return out


def reuse(repo, sha):
    """Evidence that this commit's own ci.yml passed the full suite on its tree."""
    digest = tree(sha)
    runs = re.compile(rf"https://github\.com/{re.escape(repo)}/actions/runs/(\d+)/attempts/1")
    for cert in certificates(repo, digest)[:30]:
        tested, invocation = cert.get("sourceRepositoryDigest", ""), runs.fullmatch(cert.get("runInvocationURI", ""))
        if not (SHA.fullmatch(tested) and invocation and cert.get("buildSignerDigest") == tested
                and cert.get("sourceRepositoryURI") == f"https://github.com/{repo}"):
            continue
        # The signed commit, not anything the run wrote, fixes the workflow and tree.
        if api(f"repos/{repo}/git/commits/{tested}")["tree"]["sha"] != digest:
            continue
        run = api(f"repos/{repo}/actions/runs/{int(invocation[1])}")
        if (run.get("path", "").split("@")[0] == WORKFLOW and run.get("conclusion") == "success"
                and run.get("run_attempt") == 1 and run.get("head_repository", {}).get("full_name") == repo):
            return {"source_run": run["id"], "source_event": cert.get("buildTrigger"),
                    "source_ref": cert.get("sourceRepositoryRef"), "source_tested": tested, "tree": digest}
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
    except Exception as error:  # Fail closed on anything: the full suite runs.
        print(f"ci-evidence: no evidence ({type(error).__name__})", file=sys.stderr)
        found = None
    print(f"reuse={json.dumps(found, separators=(',', ':')) if found else ''}")


if __name__ == "__main__":
    main()
