"""Require the protected production web Worker's non-versioned redaction setting."""

import os
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))

from staging_api_identity import field, provider_result, valid

NAME = "nntune-web"
HEX_ID = re.compile(r"[0-9a-f]{32}")


def verify(env, read=provider_result):
    account, worker, token = (env.get(key) for key in (
        "CLOUDFLARE_ACCOUNT_ID", "WORKER_ID", "CLOUDFLARE_API_TOKEN",
    ))
    if not (valid(HEX_ID, account) and valid(HEX_ID, worker)
            and valid(re.compile(r"[\x21-\x7e]{1,512}"), token)):
        return False
    workers = f"/client/v4/accounts/{account}/workers"
    identity = read(f"{workers}/workers/{worker}", token)
    if field(identity, "id") != worker or field(identity, "name") != NAME:
        return False
    settings = read(f"{workers}/scripts/{NAME}/settings", token)
    return field(field(settings, "observability"), "redact_query_string") is True


if __name__ == "__main__":
    try:
        ok = verify(os.environ)
    except Exception:
        ok = False
    print("Production Worker redaction verified" if ok else "::error::Production Worker redaction unverified")
    raise SystemExit(not ok)
