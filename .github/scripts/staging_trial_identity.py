"""Match the protected Worker reply to the deployed version and admitted SQL pins."""

import json
import os
import re
import sys

from staging_api_identity import decode, require, Unavailable
from staging_api_schema_gate import CategorizedFailure, GateError, compare, load_expected, parse_rows
from staging_stream_config import TRIAL_IDENTITY_MODES
from staging_trial_isolated import ROLES, selfhost_target_config
from staging_trial_role_preflight import DATABASE, oid

PROBE_ROLES = ROLES | {"app": "nntune_trial_app"}


def probe_targets(mode):
    require(mode in TRIAL_IDENTITY_MODES, "probe-mode")
    return [(f"PRIVATE_TRIAL_{role}_DB", role.lower()) for role in TRIAL_IDENTITY_MODES[mode]]


def failure_diagnostic(mode, deployment, reply):
    require(deployment["identity"] == "matched"
            and reply["build_sha"] == deployment["build_sha"], "deployment-mismatch")
    require(reply["code"] == "service_unavailable", "worker-shape")
    diagnostic = reply["diagnostic"]
    phase, binding = diagnostic["phase"], diagnostic["binding"]
    error_class, sqlstate = diagnostic["error_class"], diagnostic["sqlstate"]
    bindings = {binding for binding, _ in probe_targets(mode)}
    require(
        (phase == "version_metadata" and binding is None)
        or (binding in bindings and phase in (
            "role_env", "hyperdrive_binding", "binding_identity", "edge_connect",
            "postgres_startup_auth", "role_query", "identity_begin", "identity_query",
            "identity_rollback", "identity_decode",
        )), "diagnostic-phase",
    )
    require(error_class in ("missing_or_invalid_binding", "invalid_binding_database", "invalid_binding_user",
                            "database_mismatch", "user_mismatch", "socket", "deadline",
                            "authentication", "postgres", "connection_closed", "driver", "invalid_identity"),
            "diagnostic-class")
    require(sqlstate is None or (isinstance(sqlstate, str) and re.fullmatch(r"[A-Z0-9]{5}", sqlstate)),
            "diagnostic-sqlstate")
    return dict(binding=binding, phase=phase, error_class=error_class, sqlstate=sqlstate)


def verify(mode, pins, deployment, reply):
    require(deployment["identity"] == "matched"
            and all(reply[key] == deployment[key] for key in ("version_id", "build_sha")), "deployment-mismatch")
    targets = probe_targets(mode)
    expected = []
    for binding, key in targets:
        name, role_oid = PROBE_ROLES[key], pins["role_oids"].get(key)
        require(oid(role_oid) and oid(pins["database_oid"]), "pin-shape")
        expected.append([binding, [DATABASE, pins["database_oid"], name, role_oid, name, role_oid]])
    rows = reply["rows"]
    if mode == "app":
        [[binding, proof]] = rows
        require(isinstance(proof, dict) and proof.keys() == {"identity", "ledger"}, "app-proof-shape")
        rows = [[binding, proof["identity"]]]
    require(rows == expected and all(oid(row[i]) for _, row in rows for i in (1, 3, 5)), "role-mismatch")
    receipt = {key: deployment[key] for key in ("build_sha", "version_id", "deployment_id")} | {
        "bindings": dict.fromkeys((binding for binding, _ in targets), "matched")}
    if mode == "app":
        try:
            ledger = parse_rows(json.dumps(proof["ledger"]))
        except CategorizedFailure:
            raise Unavailable("app-ledger-shape") from None
        require(len(ledger) <= 128 and compare(load_expected(), ledger), "app-ledger-mismatch")
        receipt["app_schema"] = "matched"
    return receipt


if __name__ == "__main__":
    try:
        mode = os.environ["PRIVATE_TRIAL_IDENTITY_MODE"]
        limit = 32768 if mode == "app" else 4096
        data = sys.stdin.buffer.read(limit + 1)
        require(len(data) <= limit, "worker-body-limit")
        deployment = json.loads(os.environ["API_IDENTITY"])
        reply = decode(data, "worker-shape")
        if "diagnostic" in reply:
            diagnostic = failure_diagnostic(mode, deployment, reply)
            sys.exit(f"Disarmed trial identity check refused. {json.dumps(diagnostic)}")
        print(json.dumps(verify(mode, selfhost_target_config(os.environ["SELFHOST_TRIAL_PINS"]),
                                deployment, reply)))
    except (GateError, Unavailable, ValueError, KeyError, TypeError, RecursionError):
        sys.exit("Disarmed trial identity check refused.")
