"""Render the API-only Window 3 bindings. Default and disarm omit them."""

import json
import os
import re
import sys
import tomllib
from pathlib import Path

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

    kofra = env.get("PROGRAMMATIC_INGEST_KOFRA_ENABLED", "")
    if kofra not in ("", "true", "false"):
        raise ValueError("Invalid Window 3 Kofra arm")
    bucket = BUCKET
    origin = env.get("PROGRAMMATIC_INGEST_S3_ORIGIN", "")
    region = env.get("PROGRAMMATIC_INGEST_S3_REGION", "")
    if kofra == "true":
        bucket, origin, region = (env.get(f"KOFRA_S3_{part}", "") for part in ("BUCKET", "ENDPOINT", "REGION"))
        if (bucket, origin) != ("nntune-staging", "https://s3.kofra.app") or region not in ("us-east-1", "auto"):
            raise ValueError("Window 3 requires the dedicated Kofra staging target")
    if len(origin) > 253 or not re.fullmatch(ORIGIN, origin):
        raise ValueError("Window 3 requires a canonical HTTPS S3 origin")
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,62}", region):
        raise ValueError("Window 3 requires a valid S3 region")

    variables = {
        "INGEST_STAGING_ENABLED": "true",
        "PROGRAMMATIC_INGEST_S3_BUCKET": bucket,
        "PROGRAMMATIC_INGEST_S3_ORIGIN": origin,
        "PROGRAMMATIC_INGEST_S3_REGION": region,
    }
    return (
        [f"{key} = {json.dumps(value)}" for key, value in variables.items()],
        [f'[[env.staging.hyperdrive]]\nbinding = "{binding}"\nid = "{value}"'
         for binding, value in zip(DB_BINDINGS, ids, strict=True)],
    )


def write_kofra_secrets(env):
    stage = tomllib.loads(Path("workers/api/wrangler.toml").read_text())["env"]["staging"]
    settings = stage["vars"]
    if (stage["name"] != "nntune-api-staging" or settings.get("INGEST_STAGING_ENABLED") != "true"
            or settings.get("PROGRAMMATIC_INGEST_S3_BUCKET") != "nntune-staging"
            or settings.get("PROGRAMMATIC_INGEST_S3_ORIGIN") != "https://s3.kofra.app"
            or settings.get("PROGRAMMATIC_INGEST_S3_REGION") not in ("us-east-1", "auto")):
        raise ValueError("Kofra credentials require an armed Window 3 staging target")
    credentials = {f"KOFRA_S3_RW_{name}": env.get(f"KOFRA_S3_RW_{name}", "")
                   for name in ("ACCESS_KEY_ID", "SECRET_ACCESS_KEY")}
    for (name, value), pattern in zip(credentials.items(), (r"[A-Za-z0-9]{1,128}", r"[!-~]{1,256}"), strict=True):
        if not re.fullmatch(pattern, value):
            raise ValueError(f"Missing or invalid {name}")
    os.umask(0o077)
    with (Path(env["RUNNER_TEMP"]) / "private-staging-s3.json").open("x", encoding="ascii") as output:
        json.dump(credentials, output)


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["kofra-secrets"]:
            write_kofra_secrets(os.environ)
            sys.exit(0)
        variables, bindings = render(os.environ)
    except ValueError as error:
        sys.exit(str(error))
    print("\n".join({"vars": variables, "bindings": bindings}[sys.argv[1]]))
