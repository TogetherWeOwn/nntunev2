#!/usr/bin/env python3
"""Generate the private staging MB deployment from the binding inventory."""

import os
import tomllib
from pathlib import Path

BASE_CONFIG = """\
name = "nntune-mb-production"
main = "build/worker/shim.mjs"
compatibility_date = "2026-10-01"
workers_dev = false
preview_urls = false

[env.staging]
name = "nntune-mb-staging"
workers_dev = false
preview_urls = false

[env.staging.vars]
ENVIRONMENT = "staging"{flags}

[env.staging.observability]
enabled = true
head_sampling_rate = 1.0
redact_query_string = true
logs = {{ enabled = true, invocation_logs = true }}
traces = {{ enabled = true }}

[[env.staging.tail_consumers]]
service = "nntune-alerts-staging"
"""


def render(mode, hyperdrive_id, manifest, art_enabled=False):
    if mode == "disarm":
        return BASE_CONFIG.format(flags='\nMB_STAGING_DISABLED = "1"')
    if mode not in ("", "arm"):
        raise ValueError("Invalid staging MusicBrainz deployment mode")

    mb = next(worker for worker in manifest["worker"] if worker["name"] == "mb")
    bindings = {item["binding"]: item.get("staging") for item in mb["binding"]}
    if not hyperdrive_id or hyperdrive_id != bindings["MB_DB"]:
        raise ValueError("HYPERDRIVE_ID_MB must equal the mb MB_DB staging inventory id")

    return BASE_CONFIG.format(flags='\nART_ENABLED = "1"' if art_enabled else "") + f"""
[[env.staging.hyperdrive]]
binding = "MB_DB"
id = "{hyperdrive_id}"

[[env.staging.kv_namespaces]]
binding = "MB_CACHE"
id = "{bindings['MB_CACHE']}"

[[env.staging.r2_buckets]]
binding = "ART_CACHE"
bucket_name = "{bindings['ART_CACHE']}"
"""


if __name__ == "__main__":
    with Path(__file__).with_name("binding_manifest.toml").open("rb") as source:
        manifest = tomllib.load(source)
    print(render(
        os.getenv("MB_STAGING_MODE", ""), os.getenv("HYPERDRIVE_ID_MB", ""), manifest,
        art_enabled=os.getenv("ART_STAGING_ENABLED") == "true",
    ))
