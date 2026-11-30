"""Render the API-only Window 3 bindings. Default and disarm omit them."""

import json
import os
import re
import sys

BUCKET = "nntunev2-programmatic-ingest-staging"
DB_BINDINGS = ("PROGRAMMATIC_INGEST_AUTH_DB", "PROGRAMMATIC_INGEST_WRITER_DB")
ORIGIN = r"https://[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]*[a-z0-9])?)+"


def render(env):
    mode = env.get("PROGRAMMATIC_INGEST_MODE", "")
    if mode in ("", "disarm"):
        return [], []
    if mode != "arm":
        raise ValueError("invalid Window 3 mode")

    ids = [env.get(f"{binding}_ID", "") for binding in DB_BINDINGS]
    if (any(not re.fullmatch(r"[a-f0-9]{32}", value) for value in ids)
            or len(set(ids)) != len(ids)
            or any(value in ids for key, value in env.items()
                   if key in ("HYPERDRIVE_ID_STAGING", "HYPERDRIVE_ID_MB")
                   or re.fullmatch(r"PRIVATE_TRIAL_[A-Z]+_DB_STAGING_ID", key))):
        raise ValueError("Window 3 requires two dedicated Hyperdrive bindings")

    origin = env.get("PROGRAMMATIC_INGEST_S3_ORIGIN", "")
    region = env.get("PROGRAMMATIC_INGEST_S3_REGION", "")
    if len(origin) > 253 or not re.fullmatch(ORIGIN, origin):
        raise ValueError("Window 3 requires a canonical HTTPS S3 origin")
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,62}", region):
        raise ValueError("Window 3 requires a valid S3 region")

    variables = {
        "INGEST_STAGING_ENABLED": "true",
        "PROGRAMMATIC_INGEST_S3_BUCKET": BUCKET,
        "PROGRAMMATIC_INGEST_S3_ORIGIN": origin,
        "PROGRAMMATIC_INGEST_S3_REGION": region,
    }
    return (
        [f"{key} = {json.dumps(value)}" for key, value in variables.items()],
        [f'[[env.staging.hyperdrive]]\nbinding = "{binding}"\nid = "{value}"'
         for binding, value in zip(DB_BINDINGS, ids, strict=True)],
    )


if __name__ == "__main__":
    try:
        variables, bindings = render(os.environ)
    except ValueError as error:
        sys.exit(str(error))
    print("\n".join({"vars": variables, "bindings": bindings}[sys.argv[1]]))
