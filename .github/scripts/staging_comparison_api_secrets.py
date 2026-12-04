"""Add only the protected comparison's scoped bindings to a deploy input."""

import json
import os
from pathlib import Path

from staging_trial_isolated import ROLES, SERVING


def build_input(phase, fixture, original):
    roles = {f"PRIVATE_TRIAL_{role.upper()}_DB_ROLE": ROLES[role] for role in SERVING}
    if phase in ("upload", "all", "app"):
        return original | roles
    required = {
        "PRIVATE_LISTENING_COHORT", "PRIVATE_TRIAL_DATABASE_OID", "PRIVATE_TRIAL_MIRROR_EVIDENCE",
        "PRIVATE_TRIAL_UPLOAD_TARGET", "PRIVATE_TRIAL_UPLOAD_BEARER", "PRIVATE_TRIAL_UPLOAD_PEPPER",
        "PRIVATE_TRIAL_UPLOAD_PEPPER_VERSION",
    }
    if (phase != "serial" or fixture.keys() != required
            or any(not isinstance(value, str) or not 1 <= len(value) <= 5000 for value in fixture.values())):
        raise ValueError("Invalid protected staging comparison fixture")
    return original | roles | fixture


if __name__ == "__main__":
    try:
        phase = os.environ["PHASE"]
        runner = Path(os.environ["RUNNER_TEMP"])
        path = runner / ("private-staging-s3.json" if phase == "serial" else "trial-identity-runner.json")
        fixture = json.loads(os.environ["TRIAL_API_SECRETS"]) if phase == "serial" else {}
        combined = build_input(phase, fixture, json.loads(path.read_text()))
        os.umask(0o077)
        with path.with_suffix(".json.next").open("x") as output:
            json.dump(combined, output)
        path.with_suffix(".json.next").replace(path)
    except (ValueError, KeyError, TypeError, AttributeError, OSError):
        raise SystemExit("Protected staging comparison custody unavailable") from None
