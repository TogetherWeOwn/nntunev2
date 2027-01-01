"""Publish the route given as the one argument to the production API Worker (the public artwork
path on the Stream host).

`wrangler deploy` of the API renders no routes and a `routes` key would replace every route the
API holds (`/v1/*`, `/healthz`, the artwork patterns), so this adds the one route alone.
Re-running it is a no-op. It never removes a route; withdraw one in the dashboard.
"""

from collections.abc import Callable
from dataclasses import dataclass
import json
import os
from pathlib import Path
import sys
import urllib.error
import urllib.request

_SCRIPTS_DIR = str(Path(__file__).resolve().parents[1] / ".github" / "scripts")
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from json_boundary import (
    decode_json,
    expect_list,
    expect_object,
    optional_str,
    require_bool,
    require_field,
    require_str,
)

API = "https://api.cloudflare.com/client/v4"
SCRIPT = "nntune-api"


@dataclass(frozen=True)
class ApiRoute:
    pattern: str
    script: str | None


def parse_route(raw: object) -> ApiRoute:
    row = expect_object(raw, label="Cloudflare route")
    return ApiRoute(
        pattern=require_str(row, "pattern", label="Cloudflare route", non_empty=True),
        script=optional_str(row, "script", label="Cloudflare route"),
    )


def call(method: str, path: str, body: dict[str, object] | None = None) -> object:
    request = urllib.request.Request(
        f"{API}{path}",
        method=method,
        data=None if body is None else json.dumps(body).encode(),
        headers={
            "Authorization": f"Bearer {os.environ['CLOUDFLARE_API_TOKEN']}",
            "Content-Type": "application/json",
        },
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            raw = response.read()
    except urllib.error.HTTPError as error:
        sys.exit(f"Cloudflare refused {method} {path.rsplit('/', 1)[-1]}: HTTP {error.code}")
    payload = expect_object(decode_json(raw), label="Cloudflare response")
    if not require_bool(payload, "success", label="Cloudflare response"):
        sys.exit(f"Cloudflare did not accept {method} {path.rsplit('/', 1)[-1]}")
    return require_field(payload, "result", label="Cloudflare response")


def ensure_route(
    zone: str,
    pattern: str,
    send: Callable[..., object] = call,
) -> str:
    path = f"/zones/{zone}/workers/routes"
    routes = [parse_route(row) for row in expect_list(send("GET", path), label="Cloudflare routes")]
    held = [row for row in routes if row.pattern == pattern]
    if any(row.script != SCRIPT for row in held):
        sys.exit(f"{pattern} already belongs to another Worker")
    if held:
        return "present"
    send("POST", path, {"pattern": pattern, "script": SCRIPT})
    return "created"


if __name__ == "__main__":
    route = sys.argv[1]
    print(f"{route} -> {SCRIPT}: {ensure_route(os.environ['PRODUCTION_ZONE_ID'], route)}")
