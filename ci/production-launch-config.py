#!/usr/bin/env python3
"""Render production Worker configuration and the apex cutover topology."""

import argparse
import json
import os
import re
import sys

DOMAIN = "nntune.com"
API = "nntune-api"
WEB = "nntune-web"
API_PATHS = ("/v1/*", "/healthz", "/api/library")
SUBSONIC_PATH = "/rest/*"
HYPERDRIVE_ID = r"[0-9a-f]{32}"


def checked(env, key, pattern):
    value = env.get(key, "")
    if len(value) > 253 or not re.fullmatch(pattern, value):
        raise ValueError(f"{key} is missing or invalid")
    return value


def switch(env, key):
    return checked(env, key, "true|false") == "true"


def kofra_storage(env):
    return {
        "endpoint": checked(env, "KOFRA_S3_ENDPOINT", r"https://s3\.kofra\.app"),
        "region": checked(env, "KOFRA_S3_REGION", "auto|us-east-1"),
        "bucket": checked(env, "KOFRA_S3_BUCKET", "nntune-prod"),
        "force_path_style": True,
    }


def api_config(env, *, verified_hyperdrive_ids):
    app_db = checked(env, "PRODUCTION_API_HYPERDRIVE_ID", HYPERDRIVE_ID)
    mirror_db = env.get("PRODUCTION_MB_HYPERDRIVE_ID", "")
    bindings = {"HYPERDRIVE": app_db}
    if mirror_db:
        bindings["MB_DB"] = checked(env, "PRODUCTION_MB_HYPERDRIVE_ID", HYPERDRIVE_ID)
    if len(set(bindings.values())) != len(bindings) or set(bindings.values()) != set(verified_hyperdrive_ids):
        raise ValueError("Each production Hyperdrive binding needs its own verified target")
    variables = {
        "RP_ID": DOMAIN,
        "RP_ORIGIN": f"https://{DOMAIN}",
        "BUILD_SHA": checked(env, "DEPLOY_SHA", r"[0-9a-f]{40}"),
        "SESSION_TTL_SECS": "86400",
        "HYPERDRIVE_CACHING_DISABLED": "1",
        "INVITES_REQUIRED": str(switch(env, "PRODUCTION_INVITES_REQUIRED")).lower(),
        # The current custody path requires versioned media and digest pages.
        "PRIVATE_PLAYBACK_ENABLED": "false",
    }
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
    }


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
    parser.add_argument("target", choices=("api", "kofra-storage", "edge"))
    parser.add_argument("--verified-hyperdrive-id", action="append", default=[])
    args = parser.parse_args()
    targets = {"kofra-storage": kofra_storage, "edge": edge_plan}
    try:
        if args.target == "api":
            result = api_config(os.environ, verified_hyperdrive_ids=args.verified_hyperdrive_id)
        else:
            result = targets[args.target](os.environ)
    except ValueError as error:
        sys.exit(str(error))
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
