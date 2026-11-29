"""Read-only preflight for the protected staging measurement runner."""

import os
from pathlib import Path
import re
import runpy
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))

from subsonic_staging_health import sample_build_health
from subsonic_staging_observer import sample_pressure
from subsonic_staging_off_drain import CleanupResult, readback
from subsonic_staging_telemetry import Health, Pressure, TelemetryGate

ROOT = Path(__file__).resolve().parents[2]
MAX_BEARER_AGE = 30 * 24 * 60 * 60


def authorized_bearer(binding, now):
    if type(binding) is not str or len(binding) > 88:
        return None
    match = re.fullmatch(r"v1:([0-9]{1,20}):([0-9]{1,20}):([A-Za-z0-9_-]{43})", binding)
    if match is None:
        return None
    issued, expires = map(int, match.group(1, 2))
    # Leave enough validity for an entire hosted measurement job.
    if issued <= now and now + 300 < expires and expires - issued <= MAX_BEARER_AGE:
        return match.group(3)
    return None


def preflight(env, *, wall=time.time, clock=time.monotonic,
              verify_off=readback, pressure=sample_pressure, health=sample_build_health):
    digest = env.get("PLACEMENT_SHA256", "")
    if not re.fullmatch(r"[0-9a-f]{64}", digest) or digest != env.get("APPROVED_PLACEMENT_SHA256"):
        return "placement-approval-missing"
    bearer = authorized_bearer(env.get("SUBSONIC_MEASUREMENT_RUNNER"), int(wall()))
    if bearer is None:
        return "runner-credential-invalid"
    runner = runpy.run_path(str(ROOT / "scripts/subsonic-staging-runner.py"))
    try:
        runner["_validate_access"](
            env.get("SUBSONIC_MEASUREMENT_ACCESS_CLIENT_ID"),
            env.get("SUBSONIC_MEASUREMENT_ACCESS_CLIENT_SECRET"),
        )
        # Exhaust the generator to validate all schedule entries; send none.
        tuple(runner["prepare_requests"](
            runner["MATRIX"], bearer, env.get("SUBSONIC_MEASUREMENT_FIXTURE_KEY"),
        ))
    except runner["Stop"]:
        return "runner-credential-invalid"
    if verify_off(env, require_headroom=True) != CleanupResult.VERIFIED:
        return "off-pin-unverified"

    opened = int(clock() * 1000)
    cutoff = opened + 3000
    version = env["EXPECTED_STAGING_VERSION_ID"]
    current = health(env["EXPECTED_STAGING_BUILD_SHA"], deadline_ms=cutoff, access=env)
    db = pressure(env, deadline_ms=cutoff)
    gate = TelemetryGate(opened, version, delayed_resources=True)
    if not gate.observe(
        int(clock() * 1000),
        Pressure(int(db.observed_ms), db.measurement, db.ordinary_free),
        Health(current.observed_ms, version, current.build_sha == env["EXPECTED_STAGING_BUILD_SHA"]),
        None,
    ):
        return "pressure-not-idle"
    if verify_off(env, require_headroom=True) != CleanupResult.VERIFIED:
        return "off-pin-unverified"
    return "preflight-only-verified"


if __name__ == "__main__":
    try:
        result = preflight(os.environ)
    except Exception:
        result = "preflight-unverified"
    print(f"subsonic-staging-measurement: {result}")
    raise SystemExit(result != "preflight-only-verified")
