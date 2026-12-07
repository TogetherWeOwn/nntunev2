"""Publish the `nntune.com/rest/*` route to the production API Worker.

`wrangler deploy` of the API renders no routes and a `routes` key would replace every route the
API holds (`/v1/*`, `/healthz`, the artwork patterns), so this adds the one Subsonic route alone.
Re-running it is a no-op. It never removes a route; withdraw one in the dashboard.
"""

import json
import os
import sys
import urllib.error
import urllib.request

API = "https://api.cloudflare.com/client/v4"
PATTERN = "nntune.com/rest/*"
SCRIPT = "nntune-api"


def call(method, path, body=None):
    request = urllib.request.Request(
        f"{API}{path}", method=method, data=None if body is None else json.dumps(body).encode(),
        headers={"Authorization": f"Bearer {os.environ['CLOUDFLARE_API_TOKEN']}",
                 "Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return json.load(response)["result"]
    except urllib.error.HTTPError as error:
        sys.exit(f"Cloudflare refused {method} {path.rsplit('/', 1)[-1]}: HTTP {error.code}")


def ensure_route(zone, send=call):
    path = f"/zones/{zone}/workers/routes"
    held = [row for row in send("GET", path) if row["pattern"] == PATTERN]
    if any(row["script"] != SCRIPT for row in held):
        sys.exit(f"{PATTERN} already belongs to another Worker")
    if held:
        return "present"
    send("POST", path, {"pattern": PATTERN, "script": SCRIPT})
    return "created"


if __name__ == "__main__":
    print(f"{PATTERN} -> {SCRIPT}: {ensure_route(os.environ['PRODUCTION_ZONE_ID'])}")
