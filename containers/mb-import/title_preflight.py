#!/usr/bin/env python3
"""Write the capacity proof that `apply` needs before the job may publish track titles.

usage: python3 -B title_preflight.py <titles.json> > title-capacity.json

<titles.json> is the line the forced command's `plan` prints for a named store.
PGHOST, PGUSER and PGPASSWORD read the mirror's postgres database read only over TLS verified against the
system CA file, and
PLANETSCALE_ORG, PLANETSCALE_SERVICE_TOKEN_ID and PLANETSCALE_SERVICE_TOKEN read
the pinned branch's volume. The report names that volume by the sha256 of
organizations/<org>/databases/<database>/branches/<branch>, with the database and branch
that VOLUME pins, which `apply` compares with the host's pinned volume_identity. Exit 0
means the report passes; `apply` checks it again.
"""

import hashlib
import json
import os
import subprocess
import sys
import time
import urllib.parse
import urllib.request
from pathlib import Path

from staging_replay_deploy import MIRROR_HOST_SHA, MIRROR_METRICS, VOLUME, evidence, room

METRICS = ("planetscale_volume_capacity_bytes", "planetscale_volume_disk_usage_bytes")


def read_titles(path):
    try:
        return json.loads(Path(path).read_text())
    except (OSError, ValueError):
        return None


def read_mirror():
    host, user, password = (os.environ.get(key) for key in ("PGHOST", "PGUSER", "PGPASSWORD"))
    if not (host and user and password):
        return None
    # The server proves it is that host before the password goes, and no other inherited setting reaches libpq.
    env = {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "PGHOST": host, "PGPORT": "5432", "PGDATABASE": "postgres",
           "PGUSER": user, "PGPASSWORD": password, "PGSSLMODE": "verify-full",
           "PGSSLROOTCERT": "/etc/ssl/certs/ca-certificates.crt", "PGGSSENCMODE": "disable",
           "PGCONNECT_TIMEOUT": "8", "PGOPTIONS": "-c default_transaction_read_only=on -c statement_timeout=15s"}
    try:
        result = subprocess.run(["psql", "-XAtq", "-v", "ON_ERROR_STOP=1", "-c", MIRROR_METRICS],
                                capture_output=True, text=True, env=env, timeout=60, check=False)
        mirror = json.loads(result.stdout) if result.returncode == 0 else None
    except (OSError, subprocess.SubprocessError, ValueError):
        return None
    if not isinstance(mirror, dict):
        return None
    return {**mirror, "pinned_host": hashlib.sha256(env["PGHOST"].encode()).hexdigest() == MIRROR_HOST_SHA}


def read_volume():
    org, token_id, token = (os.environ.get(key) for key in
                            ("PLANETSCALE_ORG", "PLANETSCALE_SERVICE_TOKEN_ID", "PLANETSCALE_SERVICE_TOKEN"))
    if not (org and token_id and token):
        return None
    path = (f"organizations/{urllib.parse.quote(org, safe='')}/databases/{VOLUME['database']}/branches/"
            f"{VOLUME['branch']}")
    url = f"https://api.planetscale.com/v1/{path}/metrics/instant?metrics={','.join(METRICS)}"
    request = urllib.request.Request(url, headers={"Authorization": f"{token_id}:{token}",
                                                   "Accept": "application/json"})
    try:
        with urllib.request.urlopen(request, timeout=20) as response:
            metrics = json.load(response)["metrics"]
        # A second primary reading of either metric would leave unclear which volume was measured.
        (capacity,), (used,) = ([value["value"] for metric in metrics if metric["metric"] == name
                                 for value in metric["values"] if value.get("role") == "primary"] for name in METRICS)
        capacity, used = int(capacity), int(used)
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        return None
    return {**VOLUME, "identity": hashlib.sha256(path.encode()).hexdigest(), "capacity_bytes": capacity,
            "used_bytes": used, "read_at": int(time.time())}


def main(argv):
    if len(argv) != 2:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    report = {"titles": read_titles(argv[1]), "mirror": read_mirror(), "volume": read_volume()}
    reasons, need, free = evidence(report, int(time.time())), None, None
    if not reasons:
        shortfalls, need, free = room(report["titles"], report["mirror"], report["volume"])
        reasons += shortfalls
    report.update(verdict="refuse" if reasons else "pass", reasons=reasons, need_bytes=need, free_bytes=free)
    print(json.dumps(report, sort_keys=True))
    return 1 if reasons else 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
