#!/usr/bin/env python3
"""Deploy the playback canary to a disposable site or the owned alerts Worker."""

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
    value = os.environ.get(CONFIG, "")
    if not 0 < len(value) <= 2048:
        raise RuntimeError("Missing or invalid dedicated canary configuration")
    return value


def settings(name):
    value = api("GET", f"scripts/{name}/settings", missing=True)
    if value is not None and not owned(value):
        raise RuntimeError(f"Unowned Worker: {name}")
    return value


def schedules(name):
    return [item["cron"] for item in api("GET", f"scripts/{name}/schedules")["schedules"]]


def verify(name, sha):
    value = settings(name)
    if value is None or schedules(name) != [CRON]:
        raise RuntimeError("Canary schedule readback disagrees with deployment")
    bindings = {binding["name"]: binding for binding in value["bindings"]}
    if (bindings.get("MUSIC_CANARY_BUILD_SHA", {}).get("text") != sha
            or bindings.get("MUSIC_CANARY_ENABLED", {}).get("text") != "true"
            or bindings.get(CONFIG, {}).get("type") != "secret_text"):
        raise RuntimeError("Canary build, flag or secret readback disagrees with deployment")
    print(f"{name}: verified enabled on {sha}")


def disarm():
    api("PUT", f"scripts/{CONSUMER}/schedules", [])
    api("DELETE", f"scripts/{CONSUMER}/secrets/{CONFIG}", missing=True)
    if schedules(CONSUMER) or canary_enabled(settings(CONSUMER)):
        raise RuntimeError("Canary disarm did not clear the schedule and credential")
    print(f"{CONSUMER}: verified disabled")


def production(directory, phase, sha):
    value = settings(CONSUMER)
    if value is None:
        raise RuntimeError("Production 5xx alerts Worker must be deployed first")
    if schedules(CONSUMER) not in ([], [CRON]):
        raise RuntimeError("Unexpected schedules on the production alerts Worker")
    if phase == "canary-disarm":
        disarm()
        return
    if canary_enabled(value):
        raise RuntimeError("Canary is already enabled. Disarm before replacing its configuration.")
    value = configuration()
    try:
        consumer(directory, CONSUMER, "production", canary=value, sha=sha)
        verify(CONSUMER, sha)
    except Exception:
        disarm()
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
        verify(STAGE, sha)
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
