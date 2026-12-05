#!/usr/bin/env python3
"""Deploy the playback canary to a disposable site or the owned alerts Worker."""

import json
import os
from pathlib import Path
import re
import sys
import tempfile

from worker_5xx_alerts import api, canary_enabled, consumer, CONSUMER, delete_proof_worker, owned

STAGE = "ts-nntunev2-musiccanary"
CONFIG = "MUSIC_CANARY_CONFIG"
CRON = "*/5 * * * *"


def configuration():
    fields = {
        "key": r"ntk_[A-Za-z0-9]{43}",
        "track": r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}",
        "accessId": r"[A-Za-z0-9._-]{1,256}",
        "accessSecret": r"[A-Za-z0-9._-]{1,256}",
    }
    try:
        value = json.loads(os.environ.get(CONFIG, ""))
    except ValueError:
        value = None
    if not isinstance(value, dict) or set(value) != set(fields) or any(
        not isinstance(value[key], str) or not re.fullmatch(pattern, value[key])
        for key, pattern in fields.items()
    ):
        raise RuntimeError("Missing or invalid dedicated canary configuration")
    return json.dumps(value)


def settings(name):
    value = api("GET", f"scripts/{name}/settings", missing=True)
    if value is not None and not owned(value):
        raise RuntimeError(f"Unowned Worker: {name}")
    return value


def schedules(name):
    return [item["cron"] for item in api("GET", f"scripts/{name}/schedules")["schedules"]]


def verify(name, sha, enabled):
    value = settings(name)
    if value is None or canary_enabled(value) != enabled or schedules(name) != ([CRON] if enabled else []):
        raise RuntimeError("Canary flag or schedule readback disagrees with deployment")
    bindings = {binding["name"]: binding for binding in value["bindings"]}
    if (bindings.get("MUSIC_CANARY_BUILD_SHA", {}).get("text") != sha
            or bindings.get(CONFIG, {}).get("type") != ("secret_text" if enabled else None)):
        raise RuntimeError("Canary build or secret readback disagrees with deployment")
    print(f"{name}: verified {'enabled' if enabled else 'disabled'} on {sha}")


def disarm(directory, sha):
    consumer(directory, CONSUMER, "production", sha=sha)
    # Wrangler preserves secrets by default. Remove only the canary binding.
    api("DELETE", f"scripts/{CONSUMER}/secrets/{CONFIG}", missing=True)
    verify(CONSUMER, sha, False)


def production(directory, phase, sha):
    value = settings(CONSUMER)
    if value is None:
        raise RuntimeError("Production 5xx alerts Worker must be deployed first")
    if schedules(CONSUMER) not in ([], [CRON]):
        raise RuntimeError("Unexpected schedules on the production alerts Worker")
    if phase == "canary-disarm":
        disarm(directory, sha)
        return
    if canary_enabled(value):
        raise RuntimeError("Canary is already enabled. Disarm before replacing its configuration.")
    value = configuration()
    try:
        consumer(directory, CONSUMER, "production", canary=value, sha=sha)
        verify(CONSUMER, sha, True)
    except Exception:
        disarm(directory, sha)
        raise


def clean_stage():
    if settings(STAGE) is not None:
        delete_proof_worker(STAGE)
    print(f"{STAGE}: verified deleted")


def staging(directory, sha):
    if settings(STAGE) is not None:
        raise RuntimeError("Disposable canary Worker already exists")
    value = configuration()
    try:
        consumer(directory, STAGE, "test", canary=value, sha=sha)
        verify(STAGE, sha, True)
    except Exception:
        clean_stage()
        raise


if __name__ == "__main__":
    phase, sha = sys.argv[1:]
    if not re.fullmatch(r"[0-9a-f]{40}", sha):
        sys.exit("A full build SHA is required")
    with tempfile.TemporaryDirectory(prefix="nntune-music-canary-") as directory:
        if phase in {"canary-arm", "canary-disarm"}:
            production(Path(directory), phase, sha)
        elif phase == "stage":
            staging(Path(directory), sha)
        elif phase == "stage-clean":
            clean_stage()
        else:
            sys.exit("Unknown playback canary phase")
