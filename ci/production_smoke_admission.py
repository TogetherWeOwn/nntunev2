import json
import os
import re
import sys
from pathlib import Path

from production_smoke_enrollment import BOOTSTRAP_RUN, CLOSURE_SHA, ENROLLMENT, verify_enrollment
from staging_admission import (
    Actions, CONTRACT, MAX_ARCHIVE, POLICY, ROOT, SHA,
    digest, git, git_file, parse_json, read_archive, require, require_steps,
)

PRODUCER = ".github/workflows/production-first-launch.yml"
REPO = "TogetherWeOwn/nntunev2"
RUN = re.compile(r"[1-9][0-9]{0,15}")
DEPLOYMENT = re.compile(r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}")
JOURNEY = "post-deploy-e2e / full journey (signup → library → meter → limits)"
MAX_JOURNEY_LOG = 32 * 1024 * 1024


def verify_dispatch_checkout(env):
    sha = env.get("DEPLOY_SHA", "")
    dispatch_sha = env.get("GITHUB_SHA", "")
    require(SHA.fullmatch(sha) and env.get("GITHUB_REPOSITORY") == REPO
            and env.get("GITHUB_REF") == "refs/heads/main"
            and env.get("GITHUB_EVENT_NAME") == "workflow_dispatch"
            and env.get("GITHUB_RUN_ATTEMPT") == "1"
            and SHA.fullmatch(dispatch_sha) and dispatch_sha == env.get("GITHUB_WORKFLOW_SHA")
            and git("rev-parse", "HEAD").decode().strip() == sha,
            "Production smoke requires the pinned protected dispatch checkout")
    if sha != dispatch_sha:
        git("merge-base", "--is-ancestor", sha, dispatch_sha)
    return sha


def trusted_run(actions, run_id, workflow, sha, event, *, dispatch_sha=None):
    require(RUN.fullmatch(run_id), "Invalid smoke evidence run ID")
    row = actions.api(f"runs/{run_id}")
    head = row.get("head_sha")
    require(str(row.get("id")) == run_id and isinstance(head, str) and SHA.fullmatch(head)
            and row.get("path") == workflow
            and row.get("event") == event and row.get("head_branch") == "main" and row.get("run_attempt") == 1
            and row.get("status") == "completed" and row.get("conclusion") == "success"
            and all(row.get(key, {}).get("full_name") == REPO for key in ("repository", "head_repository")),
            "Unconfirmed exact-build smoke evidence run")
    if dispatch_sha is None:
        require(head == sha, "Unconfirmed exact-build smoke evidence run")
    else:
        git("merge-base", "--is-ancestor", sha, head)
        git("merge-base", "--is-ancestor", head, dispatch_sha)
        require(git_file(head, workflow) == git_file(sha, workflow), "Production smoke workflow source differs")
    return row


def closure_staging(actions, sha):
    trusted_run(actions, BOOTSTRAP_RUN, ".github/workflows/deploy.yml", CLOSURE_SHA, "workflow_dispatch")
    runs = actions.runs(f"workflows/deploy.yml/runs?head_sha={sha}&branch=main&event=push")
    require(len(runs) == 1, "Missing or ambiguous same-build staging run")
    run_id = str(runs[0]["id"])
    trusted_run(actions, run_id, ".github/workflows/deploy.yml", sha, "push")
    jobs = actions.attempt_jobs(run_id, "1")
    required = {
        "staging-api": ("Deploy api to staging", "Record API deployment outcome"),
        "staging-web": ("Deploy to staging",),
        JOURNEY: (
            # The pinned workflow makes staging configuration a prerequisite
            # of both executed steps. Actions can mask the prerequisite's name.
            "Run full journey", "Enforce journey evidence gate (all-skipped must fail)"),
    }
    for name, steps in required.items():
        matches = [job for job in jobs if job.get("name") == name]
        require(len(matches) == 1 and matches[0].get("head_sha") == sha
                and matches[0].get("status") == "completed" and matches[0].get("conclusion") == "success",
                "Exact-build staging deployment or smoke failed")
        # A real API deployment sets the journey's strict opening and closing
        # identity assertions. A green unconfigured API job is insufficient.
        require_steps(matches[0], steps, "Exact-build staging deployment or journey step skipped")
        if name == JOURNEY:
            job_id = str(matches[0].get("id"))
            require(RUN.fullmatch(job_id), "Invalid staged journey job ID")
            verify_journey_identities(actions.read(f"jobs/{job_id}/logs", MAX_JOURNEY_LOG), sha)
    return run_id


def verify_journey_identities(log, sha):
    lines = log.splitlines()
    for phase in ("build-identity", "build-identity-final"):
        expected = f"[{phase}] build identity: web = API = head = {sha}".encode()
        require(any(line.endswith(expected) for line in lines), "Staged journey build identity differs")


def first_launch_only(actions):
    for row in actions.runs("workflows/deploy-production.yml/runs?branch=main"):
        require(not any(job.get("name") == "deploy-production" and job.get("conclusion") == "success"
                        for job in actions.attempt_jobs(str(row["id"]), str(row["run_attempt"]))),
                "Production already has a promoted application")


def verify_smoke(actions, sha, run_id, dispatch_sha):
    staging_id = closure_staging(actions, sha)
    row = trusted_run(actions, run_id, PRODUCER, sha, "workflow_dispatch", dispatch_sha=dispatch_sha)
    matches = [job for job in actions.attempt_jobs(run_id, "1") if job.get("name") == "Run the authorized production phase"]
    require(len(matches) == 1 and matches[0].get("head_sha") == row["head_sha"] and matches[0].get("conclusion") == "success",
            "Protected production smoke job did not pass")
    require_steps(matches[0], ("Run paired production smoke", "Upload production smoke receipt"),
                  "Production smoke and cleanup did not complete")
    name = f"production-smoke-{sha}-{run_id}-1"
    artifacts = actions.listing(f"runs/{run_id}/artifacts?name={name}", "artifacts")
    require(len(artifacts) == 1, "Missing or ambiguous production smoke receipt")
    artifact = artifacts[0]
    source = artifact.get("workflow_run", {})
    require(artifact.get("name") == name and artifact.get("expired") is False
            and source.get("id") == row["id"] and source.get("head_sha") == row["head_sha"],
            "Production smoke artifact provenance differs")
    archive = actions.read(f"artifacts/{int(artifact['id'])}/zip", MAX_ARCHIVE)
    require(len(archive) == artifact.get("size_in_bytes") and "sha256:" + digest(archive) == artifact.get("digest"),
            "Production smoke archive differs")
    proof = read_archive(archive)
    require(proof == receipt(sha, run_id, staging_id, proof.get("deployments")), "Production smoke receipt differs")
    require(trusted_run(actions, run_id, PRODUCER, sha, "workflow_dispatch",
                        dispatch_sha=dispatch_sha)["head_sha"] == row["head_sha"],
            "Production smoke producer changed during verification")


def receipt(sha, run_id, staging_id, deployments):
    require(isinstance(deployments, dict) and set(deployments) == {"apiDeployment", "streamDeployment", "apiBaseline", "streamBaseline"}
            and all(isinstance(value, str) and DEPLOYMENT.fullmatch(value) for value in deployments.values()),
            "Production smoke deployment pins missing")
    return {"schema": 1, "repository": REPO, "sha": sha, "run_id": run_id, "run_attempt": "1",
            "closure_sha": CLOSURE_SHA, "staging_run_id": staging_id, "upload": "passed",
            "stream_terminal": "passed", "settlement": "passed", "disarm": "verified", "cleanup": "absent",
            "deployments": deployments, "contract_sha256": digest((ROOT / CONTRACT).read_bytes()),
            "enrollment_sha256": digest((ROOT / ENROLLMENT).read_bytes()),
            "migration_sha256": digest((ROOT / "migrations/manifest.toml").read_bytes())}


if __name__ == "__main__":
    sha, mode = verify_dispatch_checkout(os.environ), sys.argv[1]
    actions = Actions(REPO, os.environ["GITHUB_TOKEN"])
    verify_enrollment(parse_json((ROOT / POLICY).read_bytes()))
    if mode in ("prepare", "verify"):
        first_launch_only(actions)
    if mode == "prepare":
        print(closure_staging(actions, sha))
    elif mode == "verify":
        verify_smoke(actions, sha, os.environ["PRODUCTION_SMOKE_RUN_ID"], os.environ["GITHUB_SHA"])
    elif mode == "record":
        temp = Path(os.environ["RUNNER_TEMP"])
        deployments = json.loads((temp / "production-smoke-deployments.json").read_text())
        pin = receipt(sha, os.environ["GITHUB_RUN_ID"], closure_staging(actions, sha), deployments)
        (temp / "staging-admission.json").write_text(json.dumps(pin) + "\n")
    else:
        raise SystemExit("Unsupported production smoke admission operation")
