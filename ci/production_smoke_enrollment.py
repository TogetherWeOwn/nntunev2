"""Verify the independently reviewed authorization for one first-launch smoke."""

import re

from staging_admission import CONTRACT, POLICY, PRIVATE, ROOT, SHA, digest, git, git_file, parse_json, require

ENROLLMENT = "ci/production-smoke-enrollment.json"
CLOSURE_SHA = "db9431adc52f3857e35083f553a9476bd6da7f6c"
BOOTSTRAP_RUN = "46805994787"
REVIEWED_FILES = (
    ENROLLMENT, CONTRACT, "ci/staging_admission.py", "ci/production_smoke_enrollment.py", "ci/production_smoke_admission.py",
    "ci/production-smoke-measure.mjs", "ci/production-smoke-run.mjs", "ci/production-private-smoke.mjs",
    "ci/production-smoke-cleanup.mjs", "ci/production_smoke_config.py", "ci/production-first-launch.mjs",
    "ci/production-first-launch-provider.mjs", "bin/smoke.mjs", "ci/production-launch-config.py",
    "ci/production-maintenance/worker.mjs", "ci/production-maintenance/seed.mjs", "workers/stream/wrangler.toml",
    "fixtures/synthetic-flac/private-staging/tone-a.flac", "fixtures/synthetic-flac/private-staging/tone-b.flac",
    ".github/workflows/production-first-launch.yml", ".github/workflows/deploy-production.yml",
    ".github/workflows/deploy.yml", ".github/workflows/e2e-staging.yml", "e2e/package.json", "e2e/package-lock.json",
    "e2e/scripts/enforce-journey-evidence.mjs", "e2e/helpers/accounts.ts", "e2e/helpers/contract.ts",
    "e2e/playwright.config.ts", "e2e/helpers/access.ts", "e2e/helpers/build-identity.ts",
    "e2e/helpers/build-identity-live.ts", "e2e/tests/build-identity.spec.ts", "e2e/tests/zz-build-identity-final.spec.ts",
)
ASSERTIONS = {
    "invite-acceptance": "listener-library",
    "upload-to-library": "fresh-publication-library",
    "play": "play-grant-and-companion-eof",
    "seek": "fresh-publication-byte-range",
    "queue": None,
    "anonymous-refused": "anonymous-library-401",
    "unlisted-refused": "outsider-library-403",
    "revoked-or-expired-refused": None,
    "video-off": None,
    "paid-signup": None,
}


def enrolled_smoke(policy, basis_bytes, private_bytes):
    require(type(policy.get("schema")) is int and policy["schema"] == 1 and policy.get("evaluator") == "junit-map-v1",
            "Unsupported production smoke policy")
    approval = policy.get("production_smoke")
    require(isinstance(approval, dict) and approval.keys() == {"basis_sha256", "reviewed_sha", "pr", "product", "qa"}
            and approval["basis_sha256"] == digest(basis_bytes)
            and isinstance(approval["reviewed_sha"], str) and SHA.fullmatch(approval["reviewed_sha"])
            and type(approval["pr"]) is int and 0 < approval["pr"] <= 999999999,
            "Approved production smoke enrollment unavailable or mismatched")
    for role, model in (("product", "claude-opus-5-5"), ("qa", "gpt-6.2-sol")):
        require(approval[role] == {"model": model, "verdict": "approve", "sha": approval["reviewed_sha"],
                                    "reference": f"pr-{approval['pr']}-{role}"},
                "Production smoke reviewer decision differs")
    basis = parse_json(basis_bytes)
    require(type(basis.get("schema")) is int and basis["schema"] == 1 and basis.get("scope") == "first-private-production-launch"
            and basis.get("private_contract_sha256") == digest(private_bytes)
            and basis.get("hard_stop") == {
                "sha": CLOSURE_SHA, "bootstrap_run": BOOTSTRAP_RUN, "restore_run": "46809128004",
                "passed_legs": ["protected-bootstrap", "anonymous-play-401", "c3-companion-retired"],
            }, "Production smoke closure evidence differs")
    private = parse_json(private_bytes)
    criteria = basis.get("criteria")
    require(private.get("journey") == PRIVATE and isinstance(criteria, dict)
            and set(criteria) == set(ASSERTIONS) == {row["id"] for row in private["criteria"]},
            "Production smoke enrollment must cover every private criterion")
    for name, assertion in ASSERTIONS.items():
        decision = criteria[name]
        require(isinstance(decision, dict) and decision.keys() == {"assertion", "exclusion"}
                and decision["assertion"] == assertion, "Unknown production smoke assertion")
        exclusion = decision["exclusion"]
        require(isinstance(exclusion, str) and bool(exclusion.strip()),
                "Production smoke exclusion lacks rationale")
    require(basis.get("required_smoke_controls") == [
        "stream-cancel-prefix", "stream-eof", "delivery-ack", "paired-disarm", "fixture-absence",
    ], "Required production smoke controls differ")
    return approval


def verify_enrollment(policy):
    approval = enrolled_smoke(policy, (ROOT / ENROLLMENT).read_bytes(), (ROOT / CONTRACT).read_bytes())
    reviewed = approval["reviewed_sha"]
    git("fetch", "--depth=2", "--no-tags", "--refmap=", "origin", f"refs/pull/{approval['pr']}/head")
    require(git("rev-parse", "FETCH_HEAD^").decode().strip() == reviewed
            and git("diff", "--name-only", reviewed, "FETCH_HEAD").decode().splitlines() == [POLICY],
            "The reviewed proposal must be followed by only its approval commit")
    for path in REVIEWED_FILES:
        require((ROOT / path).read_bytes() == git_file(reviewed, path), "Reviewed production smoke source drift")
    return approval
