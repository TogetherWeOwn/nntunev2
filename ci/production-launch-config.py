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
STREAM = "nntune-stream"
API_PATHS = ("/v1/*", "/healthz", "/api/library", "/rest/*")
HYPERDRIVE_ID = r"[0-9a-f]{32}"
UUID = r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}"
S3_SETTINGS = {
    "S3_CONFIGURATION": UUID,
    "S3_BUCKET": r"[a-z0-9][a-z0-9-]{1,61}[a-z0-9]",
    "S3_ENDPOINT": r"https://[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]*[a-z0-9])?)+",
    "S3_REGION": r"[a-z0-9][a-z0-9-]{0,62}",
    "ROOT_VERSION": UUID,
}


def checked(env, key, pattern):
    value = env.get(key, "")
    if len(value) > 253 or not re.fullmatch(pattern, value):
        raise ValueError(f"{key} is missing or invalid")
    return value


def switch(env, key):
    return checked(env, key, "true|false") == "true"


def playback(env, settings):
    enabled = switch(env, "PRIVATE_PLAYBACK_PRODUCTION_ENABLED")
    result = {"PRIVATE_PLAYBACK_ENABLED": str(enabled).lower()}
    if enabled:
        for key, pattern in settings.items():
            result[f"PRIVATE_PLAYBACK_{key}"] = checked(env, f"PRIVATE_PLAYBACK_PRODUCTION_{key}", pattern)
        if any(tag in result["PRIVATE_PLAYBACK_S3_BUCKET"] for tag in ("staging", "fixture")):
            raise ValueError("Production playback requires a production media bucket")
    return result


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
    }
    scope = {
        "ENVIRONMENT": UUID,
        "LIBRARY": UUID,
        **{key: S3_SETTINGS[key] for key in ("S3_CONFIGURATION", "S3_BUCKET", "ROOT_VERSION")},
    }
    variables.update(playback(env, scope))
    config = {
        "name": API,
        "main": "build/worker/shim.mjs",
        "compatibility_date": "2026-10-01",
        "compatibility_flags": ["enable_request_signal"],
        "workers_dev": False,
        "preview_urls": False,
        "observability": {"enabled": False, "redact_query_string": True},
        "vars": variables,
        "hyperdrive": [{"binding": name, "id": target} for name, target in bindings.items()],
    }
    if variables["PRIVATE_PLAYBACK_ENABLED"] == "true":
        # Also validate the private Stream settings before arming the API.
        playback(env, S3_SETTINGS)
        config["services"] = [{"binding": "STREAM", "service": STREAM}]
    return config


def edge_plan():
    return {
        "dns": {"name": DOMAIN, "type": "AAAA", "content": "100::", "ttl": 1, "proxied": True},
        "routes": [
            {"pattern": f"{DOMAIN}/*", "script": WEB},
            *({"pattern": f"{DOMAIN}{path}", "script": API} for path in API_PATHS),
        ],
        "access": {
            "owner": {"domain": DOMAIN, "decision": "allow"},
            "subsonic": {"domain": f"{DOMAIN}/rest/*", "decision": "bypass"},
        },
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=("api", "stream-playback-vars", "edge"))
    parser.add_argument("--verified-hyperdrive-id", action="append", default=[])
    args = parser.parse_args()
    try:
        if args.target == "api":
            result = api_config(os.environ, verified_hyperdrive_ids=args.verified_hyperdrive_id)
        elif args.target == "stream-playback-vars":
            result = playback(os.environ, S3_SETTINGS)
        else:
            result = edge_plan()
    except ValueError as error:
        sys.exit(str(error))
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
