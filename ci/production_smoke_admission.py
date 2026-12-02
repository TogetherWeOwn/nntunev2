#!/usr/bin/env python3
"""Verify first-launch closure and the protected production smoke receipt."""

import json
import os
import re
import sys
from pathlib import Path

from staging_admission import (
    Actions, CONTRACT, MAX_ARCHIVE, POLICY, PRIVATE, ROOT, SHA, approved_contract,
    current_identity, current_main, digest, git, parse_json, read_archive, require, require_steps,
)

CLOSURE_SHA = "db9431adc52f3857e35083f553a9476bd6da7f6c"
PRODUCER = ".github/workflows/production-first-launch.yml"
REPO = "TogetherWeOwn/nntunev2"
RUN = re.compile(r"[1-9][0-9]{0,15}")
DEPLOYMENT = re.compile(r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}")


def trusted_run(actions, run_id, workflow, sha, event):
    require(RUN.fullmatch(run_id), "Invalid smoke evidence run ID")
    row = actions.api(f"runs/{run_id}")
    require(str(row.get("id")) == run_id and row.get("head_sha") == sha and row.get("path") == workflow
            and row.get("event") == event and row.get("head_branch") == "main" and row.get("run_attempt") == 1
            and row.get("status") == "completed" and row.get("conclusion") == "success"
            and all(row.get(key, {}).get("full_name") == REPO for key in ("repository", "head_repository")),
            "Unconfirmed exact-build smoke evidence run")
    return row


def closure_staging(actions, sha):
    trusted_run(actions, "46805994787", ".github/workflows/deploy.yml", CLOSURE_SHA, "workflow_dispatch")
    runs = actions.runs(f"workflows/deploy.yml/runs?head_sha={sha}&branch=main&event=push")
    require(len(runs) == 1, "Missing or ambiguous same-build staging run")
    run_id = str(runs[0]["id"])
    trusted_run(actions, run_id, ".github/workflows/deploy.yml", sha, "push")
    jobs = actions.attempt_jobs(run_id, "1")
    for name in ("staging-api", "staging-web", "post-deploy-e2e / full journey (signup → library → meter → limits)"):
        matches = [job for job in jobs if job.get("name") == name]
        require(len(matches) == 1 and matches[0].get("head_sha") == sha
                and matches[0].get("status") == "completed" and matches[0].get("conclusion") == "success",
                "Exact-build staging deployment or smoke failed")
    return run_id


def first_launch_only(actions):
    for row in actions.runs("workflows/deploy-production.yml/runs?branch=main&status=success"):
        require(not any(job.get("name") == "deploy-production" and job.get("conclusion") == "success"
                        for job in actions.attempt_jobs(str(row["id"]), str(row["run_attempt"]))),
                "Production already has a promoted application")


def verify_smoke(actions, sha, run_id):
    staging_id = closure_staging(actions, sha)
    row = trusted_run(actions, run_id, PRODUCER, sha, "workflow_dispatch")
    matches = [job for job in actions.attempt_jobs(run_id, "1") if job.get("name") == "Run the authorized production phase"]
    require(len(matches) == 1 and matches[0].get("head_sha") == sha and matches[0].get("conclusion") == "success",
            "Protected production smoke job did not pass")
    require_steps(matches[0], ("Run paired production smoke", "Upload production smoke receipt"),
                  "Production smoke and cleanup did not complete")
    name = f"production-smoke-{sha}-{run_id}-1"
    artifacts = actions.listing(f"runs/{run_id}/artifacts?name={name}", "artifacts")
    require(len(artifacts) == 1, "Missing or ambiguous production smoke receipt")
    artifact = artifacts[0]
    source = artifact.get("workflow_run", {})
    require(artifact.get("name") == name and artifact.get("expired") is False
            and source.get("id") == row["id"] and source.get("head_sha") == sha,
            "Production smoke artifact provenance differs")
    archive = actions.read(f"artifacts/{int(artifact['id'])}/zip", MAX_ARCHIVE)
    require(len(archive) == artifact.get("size_in_bytes") and "sha256:" + digest(archive) == artifact.get("digest"),
            "Production smoke archive differs")
    proof = read_archive(archive)
    require(proof == receipt(sha, run_id, staging_id, proof.get("deployments")), "Production smoke receipt differs")
    trusted_run(actions, run_id, PRODUCER, sha, "workflow_dispatch")


def receipt(sha, run_id, staging_id, deployments):
    require(isinstance(deployments, dict) and set(deployments) == {"apiDeployment", "streamDeployment"}
            and all(isinstance(value, str) and DEPLOYMENT.fullmatch(value) for value in deployments.values()),
            "Production smoke deployment pins missing")
    return {"schema": 1, "repository": REPO, "sha": sha, "run_id": run_id, "run_attempt": "1",
            "closure_sha": CLOSURE_SHA, "staging_run_id": staging_id, "upload": "passed",
            "stream_terminal": "passed", "settlement": "passed", "disarm": "verified", "cleanup": "absent",
            "deployments": deployments, "contract_sha256": digest((ROOT / CONTRACT).read_bytes()),
            "migration_sha256": digest((ROOT / "migrations/manifest.toml").read_bytes())}


if __name__ == "__main__":
    sha, mode = os.environ["DEPLOY_SHA"], sys.argv[1]
    require(SHA.fullmatch(sha) and os.environ.get("GITHUB_REPOSITORY") == REPO
            and os.environ.get("GITHUB_REF") == "refs/heads/main", "Wrong production smoke repository or candidate")
    actions = Actions(REPO, os.environ["GITHUB_TOKEN"])
    contract = approved_contract(parse_json((ROOT / POLICY).read_bytes()), (ROOT / CONTRACT).read_bytes())
    require(contract.get("journey") == PRIVATE and sha == git("rev-parse", "HEAD").decode().strip()
            and sha == current_main(sha), "Production smoke requires the approved private contract and current candidate")
    if mode in ("prepare", "verify"):
        first_launch_only(actions)
        current_identity(os.environ, sha)
    if mode == "prepare":
        print(closure_staging(actions, sha))
    elif mode == "verify":
        verify_smoke(actions, sha, os.environ["PRODUCTION_SMOKE_RUN_ID"])
    elif mode == "record":
        temp = Path(os.environ["RUNNER_TEMP"])
        deployments = json.loads((temp / "production-smoke-deployments.json").read_text())
        pin = receipt(sha, os.environ["GITHUB_RUN_ID"], closure_staging(actions, sha), deployments)
        (temp / "staging-admission.json").write_text(json.dumps(pin) + "\n")
    else:
        raise SystemExit("Unsupported production smoke admission operation")
