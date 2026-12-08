"""Hold the production API's Hyperdrive pool below its runtime login's CONNECTION LIMIT."""

import os
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))

from production_web_redaction import OutcomeUnknown, provider_patch
from staging_api_identity import Unavailable, field, provider_result, valid

# nntune_launch_runtime has CONNECTION LIMIT 10, and the deploy's own `verify-runtime` logs in as it.
# Hyperdrive's cap is soft (it overshoots by one) and its default of 60 filled the login on 2026-12-08,
# so 7 keeps a runtime slot free and leaves the shared 22-slot cluster room for the migrator.
POOL = 7
HEX_ID = re.compile(r"[0-9a-f]{32}")
TOKEN = re.compile(r"[\x21-\x7e]{1,512}")


def cap(env, read=provider_result, patch=provider_patch):
    account, hyperdrive, token = (env.get(key) for key in (
        "CLOUDFLARE_ACCOUNT_ID", "PRODUCTION_API_HYPERDRIVE_ID", "CLOUDFLARE_API_TOKEN"))
    if not (valid(HEX_ID, account) and valid(HEX_ID, hyperdrive) and valid(TOKEN, token)):
        return False
    path = f"/client/v4/accounts/{account}/hyperdrive/configs/{hyperdrive}"
    if field(read(path, token), "origin_connection_limit") != POOL:
        try:
            patch(path, token, {"origin_connection_limit": POOL})
        except OutcomeUnknown as error:
            if str(error) != "provider-transport":
                raise
            # A sent write whose response was lost may have committed: the read below decides.
    return field(read(path, token), "origin_connection_limit") == POOL


if __name__ == "__main__":
    try:
        ok, reason = cap(os.environ), ""
    except Unavailable as error:  # Fixed category text only.
        ok, reason = False, f" ({error})"
    except Exception as error:
        ok, reason = False, f" ({type(error).__name__})"
    print(f"Production API Hyperdrive pool held at {POOL}" if ok
          else f"::error::Production API Hyperdrive pool not held at {POOL}{reason}")
    raise SystemExit(not ok)
