#!/usr/bin/env python3
"""Render production Worker configuration and the apex cutover topology."""

import argparse
import json
import os
import re
import sys
import tomllib
from pathlib import Path

DOMAIN = "nntune.com"
API = "nntune-api"
WEB = "nntune-web"
API_PATHS = ("/v1/*", "/healthz", "/api/library")
SUBSONIC_PATH = "/rest/*"
HYPERDRIVE_ID = r"[0-9a-f]{32}"
UUID_V4 = r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}"
STREAM = "nntune-stream"


def checked(env, key, pattern):
    value = env.get(key, "")
    if len(value) > 253 or not re.fullmatch(pattern, value):
        raise ValueError(f"{key} is missing or invalid")
    return value


def switch(env, key):
    return checked(env, key, "true|false") == "true"


def optional_arm(env, key):
    value = env.get(key, "")
    if value not in ("", "true", "false"):
        raise ValueError(f"Invalid {key}")
    return value == "true"


def kofra_storage(env):
    return {
        "endpoint": checked(env, "KOFRA_S3_ENDPOINT", r"https://s3\.kofra\.app"),
        "region": checked(env, "KOFRA_S3_REGION", "auto|us-east-1"),
        "bucket": checked(env, "KOFRA_S3_BUCKET", "nntune-prod"),
        "force_path_style": True,
    }


def private_playback(env):
    if not optional_arm(env, "PRIVATE_PLAYBACK_PRODUCTION_ENABLED"):
        return {"PRIVATE_PLAYBACK_ENABLED": "false"}
    storage = kofra_storage(env)
    return {
        "PRIVATE_PLAYBACK_ENABLED": "true",
        "PRIVATE_PLAYBACK_S3_BUCKET": storage["bucket"],
        **{f"PRIVATE_PLAYBACK_{name}": checked(env, f"PRIVATE_PLAYBACK_PRODUCTION_{name}", UUID_V4)
           for name in ("ENVIRONMENT", "LIBRARY", "S3_CONFIGURATION", "ROOT_VERSION")},
    }


def api_config(env, *, verified_hyperdrive_ids):
    app_db = checked(env, "PRODUCTION_API_HYPERDRIVE_ID", HYPERDRIVE_ID)
    mirror_db = env.get("PRODUCTION_MB_HYPERDRIVE_ID", "")
    bindings = {"HYPERDRIVE": app_db}
    if mirror_db:
        bindings["MB_DB"] = checked(env, "PRODUCTION_MB_HYPERDRIVE_ID", HYPERDRIVE_ID)
    ingest_arm = optional_arm(env, "PROGRAMMATIC_INGEST_PRODUCTION_ENABLED")
    if ingest_arm:
        for binding in ("PROGRAMMATIC_INGEST_AUTH_DB", "PROGRAMMATIC_INGEST_WRITER_DB"):
            bindings[binding] = checked(env, f"PRODUCTION_{binding}_ID", HYPERDRIVE_ID)
    if len(set(bindings.values())) != len(bindings) or set(bindings.values()) != set(verified_hyperdrive_ids):
        raise ValueError("Each production Hyperdrive binding needs its own verified target")
    variables = {
        "RP_ID": DOMAIN,
        "RP_ORIGIN": f"https://{DOMAIN}",
        "BUILD_SHA": checked(env, "DEPLOY_SHA", r"[0-9a-f]{40}"),
        "SESSION_TTL_SECS": "86400",
        "VAULT_KEK_VERSION": "1",
        "HYPERDRIVE_CACHING_DISABLED": "1",
        "INVITES_REQUIRED": str(switch(env, "PRODUCTION_INVITES_REQUIRED")).lower(),
        **private_playback(env),
    }
    if ingest_arm:
        storage = kofra_storage(env)
        variables.update({
            "PROGRAMMATIC_INGEST_PRODUCTION_ENABLED": "true",
            "PROGRAMMATIC_INGEST_S3_BUCKET": storage["bucket"],
            "PROGRAMMATIC_INGEST_S3_ORIGIN": storage["endpoint"],
            "PROGRAMMATIC_INGEST_S3_REGION": storage["region"],
        })
    if switch(env, "PRODUCTION_SUBSONIC_ENABLED"):
        variables["SUBSONIC_REST_ENABLED"] = "1"
    return {
        "name": API,
        "main": "build/worker/shim.mjs",
        "compatibility_date": "2026-10-01",
        "compatibility_flags": ["enable_request_signal"],
        "workers_dev": False,
        "preview_urls": False,
        "observability": {
            "enabled": True,
            "head_sampling_rate": 1.0,
            "redact_query_string": True,
            "logs": {"enabled": True, "invocation_logs": True},
            # The launch mailer needs a verified credential-free webhook path.
            "traces": {"enabled": False},
        },
        "vars": variables,
        "hyperdrive": [{"binding": name, "id": target} for name, target in bindings.items()],
        **({"services": [{"binding": "STREAM", "service": STREAM}]}
           if variables["PRIVATE_PLAYBACK_ENABLED"] == "true" else {}),
    }


def stream_config(env):
    config = tomllib.loads((Path(__file__).resolve().parents[1] / "workers/stream/wrangler.toml").read_text())
    for key in ("env", "build", "routes"):
        config.pop(key, None)
    config.update(workers_dev=False, preview_urls=False, compatibility_flags=["enable_request_signal"])
    variables = {"ENVIRONMENT": "production", **private_playback(env)}
    variables.pop("PRIVATE_PLAYBACK_ENVIRONMENT", None)
    variables.pop("PRIVATE_PLAYBACK_LIBRARY", None)
    if variables["PRIVATE_PLAYBACK_ENABLED"] == "true":
        storage = kofra_storage(env)
        variables.update(PRIVATE_PLAYBACK_S3_ENV_CREDENTIALS="true",
                         PRIVATE_PLAYBACK_S3_ENDPOINT=storage["endpoint"], PRIVATE_PLAYBACK_S3_REGION=storage["region"])
        config["limits"] = {"subrequests": 132000}
    config["vars"] = variables
    return config


def kofra_secrets(env, worker, config):
    fields = {"ACCESS_KEY_ID": r"[a-zA-Z0-9]{1,128}", "SECRET_ACCESS_KEY": r"[!-~]{1,256}"}
    variables = config["vars"]
    if worker == "api" and variables.get("PROGRAMMATIC_INGEST_PRODUCTION_ENABLED") == "true":
        role, prefix = "RW", "KOFRA_S3_RW"
    elif worker == "stream" and variables.get("PRIVATE_PLAYBACK_ENABLED") == "true":
        role, prefix = "RO", "PRIVATE_PLAYBACK_S3_ENV"
    else:
        raise ValueError("Kofra secrets require an armed production Worker")
    return {f"{prefix}_{field}": checked(env, f"KOFRA_S3_{role}_{field}", pattern)
            for field, pattern in fields.items()}


def edge_plan(env):
    access = {"owner": {"domain": DOMAIN, "decision": "allow"}}
    api_paths = API_PATHS
    if switch(env, "PRODUCTION_SUBSONIC_ENABLED"):
        api_paths = (*api_paths, SUBSONIC_PATH)
        access["subsonic"] = {"domain": f"{DOMAIN}{SUBSONIC_PATH}", "decision": "bypass"}
    return {
        "dns": {"name": DOMAIN, "type": "AAAA", "content": "100::", "ttl": 1, "proxied": True},
        "routes": [
            {"pattern": f"{DOMAIN}/*", "script": WEB},
            *({"pattern": f"{DOMAIN}{path}", "script": API} for path in api_paths),
        ],
        "access": access,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=("api", "stream", "kofra-storage", "edge"))
    parser.add_argument("--verified-hyperdrive-id", action="append", default=[])
    parser.add_argument("--kofra-secrets-file", type=Path)
    args = parser.parse_args()
    targets = {"stream": stream_config, "kofra-storage": kofra_storage, "edge": edge_plan}
    try:
        if args.target == "api":
            result = api_config(os.environ, verified_hyperdrive_ids=args.verified_hyperdrive_id)
        else:
            result = targets[args.target](os.environ)
        if args.kofra_secrets_file:
            if args.target not in ("api", "stream"):
                raise ValueError("Kofra secrets require a Worker target")
            secrets = kofra_secrets(os.environ, args.target, result)
            os.umask(0o077)
            with args.kofra_secrets_file.open("x", encoding="ascii") as output:
                json.dump(secrets, output)
    except ValueError as error:
        sys.exit(str(error))
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
