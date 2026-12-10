#!/usr/bin/env python3
"""Render production Worker configuration and the apex cutover topology."""

import argparse
import base64
import hashlib
import hmac
import json
import os
import re
import sys
import time
import tomllib
from pathlib import Path

DOMAIN = "nntune.com"
API = "nntune-api"
WEB = "nntune-web"
API_PATHS = ("/v1/*", "/healthz", "/api/library")
HYPERDRIVE_ID = r"[0-9a-f]{32}"
UUID_V4 = r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}"
STREAM = "nntune-stream"
MB = "nntune-mb-production"
STREAM_ORIGIN = "https://stream.nntune.com"
ART_ORIGIN = "https://art.nntune.com"
DATABASE_REGION = "aws:us-east-1"
FULFILMENT_CRON = "*/5 * * * *"
# The tick pulls each lossless file twice (hash, then seal), so a 16-track album spends far more than the default
# 30 s of CPU. A tick killed at the default limit never releases its 30-minute run lease and stalls the queue.
FULFILMENT_CPU_MS = 300_000


def checked(env, key, pattern, max_len=253):
    value = env.get(key, "")
    if len(value) > max_len or not re.fullmatch(pattern, value):
        raise ValueError(f"{key} is missing or invalid")
    return value


def switch(env, key):
    return checked(env, key, "true|false") == "true"


def optional_arm(env, key):
    value = env.get(key, "")
    if value not in ("", "true", "false"):
        raise ValueError(f"Invalid {key}")
    return value == "true"


def kofra_storage(env):
    return {
        "endpoint": checked(env, "KOFRA_S3_ENDPOINT", r"https://s3\.kofra\.app"),
        "region": checked(env, "KOFRA_S3_REGION", "auto|us-east-1"),
        "bucket": checked(env, "KOFRA_S3_BUCKET", "nntune-prod"),
        "force_path_style": True,
    }


def private_playback(env):
    if not optional_arm(env, "PRIVATE_PLAYBACK_PRODUCTION_ENABLED"):
        return {"PRIVATE_PLAYBACK_ENABLED": "false"}
    storage = kofra_storage(env)
    return {
        "PRIVATE_PLAYBACK_ENABLED": "true",
        "PRIVATE_PLAYBACK_S3_BUCKET": storage["bucket"],
        **{f"PRIVATE_PLAYBACK_{name}": checked(env, f"PRIVATE_PLAYBACK_PRODUCTION_{name}", UUID_V4)
           for name in ("ENVIRONMENT", "LIBRARY", "S3_CONFIGURATION", "ROOT_VERSION")},
        "PRIVATE_PLAYBACK_CUSTODY_FINGERPRINT": custody_fingerprint(env),
    }


def canonical_api_key(env, name, *, exact_length=False):
    raw = env.get(name, "")
    try:
        material = base64.b64decode(raw + "=" * (-len(raw) % 4), altchars=b"-_", validate=True)
    except ValueError:
        raise ValueError(f"{name} is missing or invalid") from None
    canonical = base64.urlsafe_b64encode(material).decode("ascii").rstrip("=")
    legacy = base64.b64encode(material).decode("ascii")
    if len(material) < 32 or (exact_length and len(material) != 32) or raw not in (canonical, legacy):
        raise ValueError(f"{name} is missing or invalid")
    return canonical


def first_launch_api_secrets(env):
    """Preserve legacy key bytes while emitting the Worker's canonical encoding."""
    mail = {name: env.get(name, "") for name in ("EMAIL_API_KEY", "EMAIL_WEBHOOK_URL")}
    if not all(mail.values()):
        raise ValueError("Production first-launch mail credentials are missing")
    return {
        "SESSION_SECRET_BASE64": canonical_api_key(env, "SESSION_SECRET_BASE64"),
        "VAULT_KEK_BASE64": canonical_api_key(env, "VAULT_KEK_BASE64", exact_length=True),
        **mail,
        **owner_bootstrap_secrets(env),
    }


def owner_bootstrap_secrets(env):
    owner = env.get("PRODUCTION_ACCESS_OWNER_EMAIL", "").strip().lower()
    if not owner:
        return {}
    if (len(owner.encode()) > 254 or not re.fullmatch(r"[^\s@]+@[^\s@]+", owner)
            or any(ord(char) < 32 or 127 <= ord(char) <= 159 for char in owner)
            or "." not in owner.split("@")[1]):
        raise ValueError("Production owner email is invalid")
    return {"OWNER_BOOTSTRAP_EMAIL": owner}


def api_config(env, *, verified_hyperdrive_ids):
    app_db = checked(env, "PRODUCTION_API_HYPERDRIVE_ID", HYPERDRIVE_ID)
    mirror_db = env.get("PRODUCTION_MB_HYPERDRIVE_ID", "")
    bindings = {"HYPERDRIVE": app_db}
    if mirror_db:
        bindings["MB_DB"] = checked(env, "PRODUCTION_MB_HYPERDRIVE_ID", HYPERDRIVE_ID)
    ingest_arm = optional_arm(env, "PROGRAMMATIC_INGEST_PRODUCTION_ENABLED")
    fulfilment_arm = optional_arm(env, "REQUEST_FULFILMENT_PRODUCTION_ENABLED")
    fixture_arm = optional_arm(env, "MUSIC_P1_PRODUCTION_FIXTURE_ENABLED")
    if ingest_arm:
        for binding in ("PROGRAMMATIC_INGEST_AUTH_DB", "PROGRAMMATIC_INGEST_WRITER_DB"):
            bindings[binding] = checked(env, f"PRODUCTION_{binding}_ID", HYPERDRIVE_ID)
    if fulfilment_arm or fixture_arm:
        if not (ingest_arm and optional_arm(env, "PRIVATE_PLAYBACK_PRODUCTION_ENABLED")):
            raise ValueError("The catalogue writer requires the production ingest and playback arms")
        bindings["REQUEST_FULFILMENT_INGEST_DB"] = checked(env, "PRODUCTION_REQUEST_FULFILMENT_DB_ID", HYPERDRIVE_ID)
    if fulfilment_arm and (fixture_arm or not mirror_db):
        raise ValueError("Production fulfilment requires the mirror with the fixture off")
    if len(set(bindings.values())) != len(bindings) or set(bindings.values()) != set(verified_hyperdrive_ids):
        raise ValueError("Each production Hyperdrive binding needs its own verified target")
    variables = {
        "RP_ID": DOMAIN,
        "RP_ORIGIN": f"https://{DOMAIN}",
        "BUILD_SHA": checked(env, "DEPLOY_SHA", r"[0-9a-f]{40}"),
        "SESSION_TTL_SECS": "86400",
        "VAULT_KEK_VERSION": "1",
        "HYPERDRIVE_CACHING_DISABLED": "1",
        "INVITES_REQUIRED": str(switch(env, "PRODUCTION_INVITES_REQUIRED")).lower(),
        **private_playback(env),
    }
    if ingest_arm:
        storage = kofra_storage(env)
        variables.update({
            "PROGRAMMATIC_INGEST_PRODUCTION_ENABLED": "true",
            "PROGRAMMATIC_INGEST_S3_BUCKET": storage["bucket"],
            "PROGRAMMATIC_INGEST_S3_ORIGIN": storage["endpoint"],
            "PROGRAMMATIC_INGEST_S3_REGION": storage["region"],
        })
    if optional_arm(env, "HEADLESS_PLAYBACK_PRODUCTION_ENABLED"):
        # `ntk_` play grants need the native keyring (shipped by the ingest arm) and the
        # play-grant secret (shipped by the playback arm); the Worker accepts only this origin pair.
        if not (ingest_arm and variables["PRIVATE_PLAYBACK_ENABLED"] == "true"):
            raise ValueError("Headless playback needs the ingest and playback arms")
        variables.update(HEADLESS_PLAYBACK="1", STREAM_PUBLIC_ORIGIN=STREAM_ORIGIN)
    protected = env.get("PROTECTED_PLAYER_PRODUCTION", "")
    if protected not in ("", "false", "off"):
        # Unset renders no var, so the Worker's own default (off) holds; a deploy drops a live var it omits.
        if protected not in ("admin", "on") or variables["PRIVATE_PLAYBACK_ENABLED"] != "true":
            raise ValueError("PROTECTED_PLAYER_PRODUCTION is invalid or the playback arm is off")
        variables["PROTECTED_PLAYER"] = protected
        if protected == "admin" and env.get("PROTECTED_PLAYER_PRODUCTION_ALLOW"):
            variables["PROTECTED_PLAYER_ALLOW"] = checked(
                env, "PROTECTED_PLAYER_PRODUCTION_ALLOW", r"[A-Za-z0-9_-]{1,64}(,[A-Za-z0-9_-]{1,64}){0,19}",
                max_len=20 * 64 + 19)
    if fixture_arm:
        if "HEADLESS_PLAYBACK" in variables:
            raise ValueError("MUSIC-P1 fixture needs headless playback off")
        variables["MUSIC_P1_FIXTURE_ENABLED"] = "1"
    services = ([{"binding": "STREAM", "service": STREAM}]
                if variables["PRIVATE_PLAYBACK_ENABLED"] == "true" else [])
    if optional_arm(env, "ART_PRODUCTION_ENABLED"):
        if not mirror_db:
            raise ValueError("Production artwork needs the verified MusicBrainz mirror")
        art_origin = env.get("PRODUCTION_ART_PUBLIC_ORIGIN") or ART_ORIGIN
        if art_origin not in (ART_ORIGIN, STREAM_ORIGIN):
            raise ValueError("Invalid production artwork origin")
        variables.update(ART_ENABLED="1", ART_PUBLIC_ORIGIN=art_origin)
        services.append({"binding": "ART_MB", "service": MB})
    if fulfilment_arm or fixture_arm:
        variables["REQUEST_FULFILMENT_SOURCE_AUDIO"] = "1"
    if fulfilment_arm:
        variables["REQUEST_FULFILMENT_ENABLED"] = "1"
        # The source key allows 8 jobs, and the source queues its own upstream transfers.
        variables["MUSIC_SOURCE_MAX_CONCURRENT_JOBS"] = "4"
        # Unset keeps the Worker default; -1 is unlimited.
        if env.get("SERVICE_ACCOUNT_MONTHLY_REQUESTS"):
            variables["SERVICE_ACCOUNT_MONTHLY_REQUESTS"] = checked(
                env, "SERVICE_ACCOUNT_MONTHLY_REQUESTS", r"-1|[0-9]{1,6}|1000000")
    return {
        "name": API,
        "main": "build/worker/shim.mjs",
        "compatibility_date": "2026-10-01",
        # The production mailer and Stripe client use redirect "error", which needs fetch_redirect_error;
        # the mail relay is a same-account workers.dev host, which needs global_fetch_strictly_public.
        "compatibility_flags": ["enable_request_signal", "fetch_redirect_error", "global_fetch_strictly_public"],
        "workers_dev": False,
        "preview_urls": False,
        # Every request makes several sequential Hyperdrive round trips to PlanetScale in AWS us-east-1;
        # running beside it makes each one cheap instead of crossing the caller-to-origin path.
        "placement": {"region": DATABASE_REGION},
        "observability": {
            "enabled": True,
            "head_sampling_rate": 1.0,
            "redact_query_string": True,
            "logs": {"enabled": True, "invocation_logs": True},
            "traces": {"enabled": True},
        },
        "vars": variables,
        "hyperdrive": [{"binding": name, "id": target} for name, target in bindings.items()],
        "triggers": {"crons": [FULFILMENT_CRON] if fulfilment_arm else []},
        **({"limits": {"cpu_ms": FULFILMENT_CPU_MS}} if fulfilment_arm else {}),
        **({"services": services} if services else {}),
    }


def stream_config(env):
    pipelined = optional_arm(env, "PRIVATE_PLAYBACK_PRODUCTION_PIPELINED_FIRST_BYTE")
    config = tomllib.loads((Path(__file__).resolve().parents[1] / "workers/stream/wrangler.toml").read_text())
    for key in ("env", "build", "routes"):
        config.pop(key, None)
    config.update(workers_dev=False, preview_urls=False, compatibility_flags=["enable_request_signal"])
    variables = {"ENVIRONMENT": "production", "BUILD_SHA": checked(env, "DEPLOY_SHA", r"[0-9a-f]{40}"),
                 **private_playback(env)}
    variables.pop("PRIVATE_PLAYBACK_ENVIRONMENT", None)
    variables.pop("PRIVATE_PLAYBACK_LIBRARY", None)
    if variables["PRIVATE_PLAYBACK_ENABLED"] == "true":
        storage = kofra_storage(env)
        variables.update(PRIVATE_PLAYBACK_S3_ENV_CREDENTIALS="true",
                         PRIVATE_PLAYBACK_S3_ENDPOINT=storage["endpoint"], PRIVATE_PLAYBACK_S3_REGION=storage["region"])
        if pipelined:
            variables["PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE"] = "true"
        config["limits"] = {"subrequests": 132000}
    config["vars"] = variables
    return config


def mb_config(env, *, verified_hyperdrive_ids):
    with (Path(__file__).resolve().parents[1] / ".github/scripts/binding_manifest.toml").open("rb") as source:
        inventory = tomllib.load(source)
    worker = next(entry for entry in inventory["worker"] if entry["name"] == "mb")
    bindings = {binding["binding"]: binding for binding in worker["binding"]}
    variables = {"ENVIRONMENT": "production", "BUILD_SHA": checked(env, "DEPLOY_SHA", r"[0-9a-f]{40}")}
    config = {
        "name": MB,
        "main": "build/worker/shim.mjs",
        "compatibility_date": "2026-10-01",
        "workers_dev": False,
        "preview_urls": False,
        "placement": {"region": DATABASE_REGION},
        "observability": {
            "enabled": True,
            "head_sampling_rate": 1.0,
            "redact_query_string": True,
            "logs": {"enabled": True, "invocation_logs": True},
            "traces": {"enabled": True},
        },
        "vars": variables,
    }
    mirror = checked(env, "PRODUCTION_MB_HYPERDRIVE_ID", HYPERDRIVE_ID)
    old_mirror = bindings["MB_DB"]
    if (list(verified_hyperdrive_ids) != [mirror]
            or mirror in (old_mirror["staging"], old_mirror["prod"], env.get("PRODUCTION_API_HYPERDRIVE_ID"))):
        raise ValueError("Production MusicBrainz needs a distinct verified Hyperdrive")
    variables["ART_ENABLED"] = "1"
    config.update(
        hyperdrive=[{"binding": "MB_DB", "id": mirror}],
        kv_namespaces=[{"binding": "MB_CACHE", "id": bindings["MB_CACHE"]["prod"]}],
        r2_buckets=[{"binding": "ART_CACHE", "bucket_name": bindings["ART_CACHE"]["prod"]}],
    )
    return config


def ingest_policy(env):
    """The one-credential production policy the armed ingest route admits."""
    try:
        policy = json.loads(env.get("PRODUCTION_PROGRAMMATIC_INGEST_POLICY", ""))
    except json.JSONDecodeError:
        policy = None
    uuids = ("environment", "library", "configuration", "root_version")
    credentials = policy.get("credentials") if isinstance(policy, dict) else None
    if not (isinstance(policy, dict) and set(policy) == {*uuids, "credentials"}
            and all(isinstance(policy[key], str) and re.fullmatch(UUID_V4, policy[key]) for key in uuids)
            and isinstance(credentials, list) and len(credentials) == 1
            and isinstance(credentials[0], dict) and set(credentials[0]) == {"id", "hmac_sha256"}
            and isinstance(credentials[0]["id"], str) and re.fullmatch(r"[A-Za-z0-9_-]{1,64}", credentials[0]["id"])
            and isinstance(credentials[0]["hmac_sha256"], str)
            and re.fullmatch(r"[0-9a-f]{64}", credentials[0]["hmac_sha256"])):
        raise ValueError("PRODUCTION_PROGRAMMATIC_INGEST_POLICY is missing or invalid")
    return json.dumps(policy, separators=(",", ":"), sort_keys=True)


def native_pepper(env):
    """The Worker accepts only canonical unpadded base64url of 32 to 256 bytes."""
    raw = env.get("PRODUCTION_NATIVE_REST_PEPPER_BASE64", "")
    if not re.fullmatch(r"[A-Za-z0-9_-]{43,342}", raw):
        raise ValueError("PRODUCTION_NATIVE_REST_PEPPER_BASE64 is missing or invalid")
    try:
        decoded = base64.urlsafe_b64decode(raw + "=" * (-len(raw) % 4))
    except ValueError:
        decoded = b""
    if not 32 <= len(decoded) <= 256 or base64.urlsafe_b64encode(decoded).rstrip(b"=").decode() != raw:
        raise ValueError("PRODUCTION_NATIVE_REST_PEPPER_BASE64 is missing or invalid")
    return raw


def ingest_secrets(env):
    policy = ingest_policy(env)
    version = checked(env, "PRODUCTION_NATIVE_REST_PEPPER_VERSION", r"[1-9][0-9]{0,5}")
    # The arm must admit exactly the namespace and credential row the database phase seeded.
    try:
        seed = json.loads(env.get("PRODUCTION_PROGRAMMATIC_INGEST_SEED", ""))
    except json.JSONDecodeError:
        seed = None
    admitted = json.loads(policy)
    if not (isinstance(seed, dict) and seed.get("environment") == admitted["environment"]
            and seed.get("library") == admitted["library"]
            and seed.get("credential_id") == admitted["credentials"][0]["id"]
            and seed.get("key_hmac") == admitted["credentials"][0]["hmac_sha256"]
            and seed.get("pepper_version") == version):
        raise ValueError("PRODUCTION_PROGRAMMATIC_INGEST_SEED does not match the policy")
    pepper = native_pepper(env)
    # The smoke bearer must be the Worker's display shape and match the admitted HMAC.
    bearer = env.get("PRODUCTION_PROGRAMMATIC_INGEST_SMOKE_BEARER", "")
    decoded = base64.urlsafe_b64decode(pepper + "=" * (-len(pepper) % 4))
    if not (re.fullmatch(r"ntk_[A-Za-z0-9]{43}", bearer) and hmac.compare_digest(
            hmac.new(decoded, bearer.encode(), hashlib.sha256).hexdigest(), admitted["credentials"][0]["hmac_sha256"])):
        raise ValueError("PRODUCTION_PROGRAMMATIC_INGEST_SMOKE_BEARER does not match the policy")
    return {
        "PROGRAMMATIC_INGEST_POLICY": policy,
        "PROGRAMMATIC_INGEST_MEDIA_ROOT": checked(env, "PRODUCTION_PROGRAMMATIC_INGEST_MEDIA_ROOT", r"[0-9a-f]{64}"),
        "PROGRAMMATIC_INGEST_DATABASE_OID": checked(env, "PRODUCTION_DATABASE_OID", r"[1-9][0-9]{0,9}"),
        "NATIVE_REST_PEPPER_BASE64": pepper,
        "NATIVE_REST_PEPPER_VERSION": version,
    }


def playback_secrets(env):
    """Shared API and Stream playback custody, supplied only to an armed deploy."""
    secrets = {
        "PRIVATE_PLAYBACK_ROOT_KEY": checked(env, "PRODUCTION_PRIVATE_PLAYBACK_ROOT_KEY", r"[0-9a-f]{64}"),
        "PRIVATE_PLAYBACK_CUSTODY_SECRET": checked(env, "PRODUCTION_PRIVATE_PLAYBACK_CUSTODY_SECRET", r"[!-~]{32,253}"),
        "PLAY_GRANT_SECRET": checked(env, "PRODUCTION_PLAY_GRANT_SECRET", r"[!-~]{32,253}"),
        # Stream signs delivered-byte settlements to the API with it.
        "METER_SINK_SECRET": checked(env, "PRODUCTION_METER_SINK_SECRET", r"[!-~]{32,253}"),
    }
    if len(set(secrets.values())) != len(secrets):
        raise ValueError("Production playback secrets must be distinct")
    return secrets


def custody_fingerprint(env):
    """Keyed by the random root key, so the published value reveals nothing about the secrets.

    API and Stream each carry it as a plain var; equal values prove both hold the same custody set.
    The deploy never holds those secrets, so it reuses the value the live Workers already carry.
    """
    if env.get("PRIVATE_PLAYBACK_PRODUCTION_CUSTODY_FINGERPRINT"):
        return checked(env, "PRIVATE_PLAYBACK_PRODUCTION_CUSTODY_FINGERPRINT", r"[0-9a-f]{64}")
    secrets = playback_secrets(env)
    message = "\0".join(("nntune-production-playback-custody-v1", secrets["PRIVATE_PLAYBACK_CUSTODY_SECRET"],
                          secrets["PLAY_GRANT_SECRET"], secrets["METER_SINK_SECRET"]))
    return hmac.new(bytes.fromhex(secrets["PRIVATE_PLAYBACK_ROOT_KEY"]), message.encode("ascii"),
                    hashlib.sha256).hexdigest()


UUID = r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}"


def listening_cohort(env, now=None):
    """The owner-only private listening policy, held to the API's own parser so it never fails to load.

    The Worker requires a key-field owner ID, up to eight positive i64 invites, a nonzero u64
    deadline and, when present, a lowercase UUID scope. A scope here must also name the playback pins.
    """
    try:
        cohort = json.loads(env.get("PRODUCTION_PRIVATE_LISTENING_COHORT", ""))
    except json.JSONDecodeError:
        cohort = None
    now = int(time.time()) if now is None else now
    whole = lambda value, low, high: type(value) is int and low <= value <= high
    scope = cohort.get("library_scope") if isinstance(cohort, dict) else None
    if not (isinstance(cohort, dict) and {"owner_user_id", "invite_ids", "expires_at"} <= set(cohort)
            <= {"owner_user_id", "invite_ids", "expires_at", "library_scope"}
            and isinstance(cohort["owner_user_id"], str)
            and re.fullmatch(r"[A-Za-z0-9_-]{1,128}", cohort["owner_user_id"])
            and isinstance(cohort["invite_ids"], list) and len(cohort["invite_ids"]) <= 8
            and all(whole(item, 1, 2**63 - 1) for item in cohort["invite_ids"])
            and whole(cohort["expires_at"], now + 1, 2**63 - 1)  # Library binds it as PostgreSQL INT8
            and (scope is None or (isinstance(scope, dict) and set(scope) == {"environment_id", "library_id"}
                                   and all(isinstance(value, str) and re.fullmatch(UUID, value)
                                           for value in scope.values())
                                   and scope["environment_id"] == env.get("PRIVATE_PLAYBACK_PRODUCTION_ENVIRONMENT")
                                   and scope["library_id"] == env.get("PRIVATE_PLAYBACK_PRODUCTION_LIBRARY")))):
        raise ValueError("PRODUCTION_PRIVATE_LISTENING_COHORT is missing or invalid")
    rendered = json.dumps(cohort, separators=(",", ":"), sort_keys=True)
    if len(rendered) > 1024:
        raise ValueError("PRODUCTION_PRIVATE_LISTENING_COHORT is missing or invalid")
    return rendered


def coarmed_storage(env, secrets):
    """The owner upload namespace and published catalogue use distinct libraries."""
    admitted = json.loads(secrets["PROGRAMMATIC_INGEST_POLICY"])
    pins = {
        "environment": env.get("PRIVATE_PLAYBACK_PRODUCTION_ENVIRONMENT"),
        "configuration": env.get("PRIVATE_PLAYBACK_PRODUCTION_S3_CONFIGURATION"),
        "root_version": env.get("PRIVATE_PLAYBACK_PRODUCTION_ROOT_VERSION"),
    }
    if (any(admitted[name] != value for name, value in pins.items())
            or secrets["PROGRAMMATIC_INGEST_MEDIA_ROOT"] != secrets["PRIVATE_PLAYBACK_ROOT_KEY"]):
        raise ValueError("Co-armed ingest and playback must share environment, configuration and root")
    if admitted["library"] == env.get("PRIVATE_PLAYBACK_PRODUCTION_LIBRARY"):
        raise ValueError("Co-armed ingest and playback require distinct libraries")


def music_fixture_plan(env, cohort):
    raw = env.get("PRODUCTION_MUSIC_P1_FIXTURE_PLAN", "")
    try:
        plan = json.loads(raw) if len(raw.encode()) <= 4096 else None
    except (UnicodeError, ValueError):
        plan = None
    now = int(time.time())
    if not (isinstance(plan, dict) and set(plan) == {"owner", "expires_at", "tracks"}
            and plan["owner"] == cohort["owner_user_id"]
            and type(plan["expires_at"]) is int and now < plan["expires_at"] <= now + 1800
            and plan["expires_at"] <= cohort["expires_at"]
            and isinstance(plan["tracks"], list) and len(plan["tracks"]) == 2):
        raise ValueError("MUSIC-P1 fixture plan is invalid")
    return raw


def kofra_secrets(env, worker, config):
    fields = {"ACCESS_KEY_ID": r"[a-zA-Z0-9]{1,128}", "SECRET_ACCESS_KEY": r"[!-~]{1,256}"}
    variables = config["vars"]
    pairs = []
    secrets = {}
    if worker == "api" and variables.get("PROGRAMMATIC_INGEST_PRODUCTION_ENABLED") == "true":
        pairs.append(("RW", "KOFRA_S3_RW"))
        secrets.update(ingest_secrets(env))
    if worker == "stream" and variables.get("PRIVATE_PLAYBACK_ENABLED") == "true":
        pairs.append(("RO", "PRIVATE_PLAYBACK_S3_ENV"))
    if worker in ("api", "stream") and variables.get("PRIVATE_PLAYBACK_ENABLED") == "true":
        secrets.update(playback_secrets(env))
    if worker == "api" and variables.get("PRIVATE_PLAYBACK_ENABLED") == "true":
        secrets["PRIVATE_LISTENING_COHORT"] = listening_cohort(env)
        if variables.get("MUSIC_P1_FIXTURE_ENABLED") == "1":
            secrets["MUSIC_P1_FIXTURE_PLAN"] = music_fixture_plan(env, json.loads(secrets["PRIVATE_LISTENING_COHORT"]))
        if "PROGRAMMATIC_INGEST_POLICY" in secrets:
            coarmed_storage(env, secrets)
    if not secrets:
        raise ValueError("Kofra secrets require an armed production Worker")
    for role, prefix in pairs:
        secrets.update({f"{prefix}_{field}": checked(env, f"KOFRA_S3_{role}_{field}", pattern)
                        for field, pattern in fields.items()})
    if variables.get("REQUEST_FULFILMENT_SOURCE_AUDIO") == "1":
        secrets.update(fulfilment_writer_secrets(env, secrets))
    if variables.get("REQUEST_FULFILMENT_ENABLED") == "1":
        secrets.update(music_source_secrets(env))
    return secrets


def fulfilment_writer_secrets(env, secrets):
    owner = json.loads(secrets["PRIVATE_LISTENING_COHORT"])
    if owner.get("library_scope") is None:
        raise ValueError("Production fulfilment requires the private catalogue scope")
    bearer = checked(env, "PRODUCTION_REQUEST_FULFILMENT_INGEST_BEARER", r"ntk_[A-Za-z0-9]{43}")
    credential = checked(env, "PRODUCTION_REQUEST_FULFILMENT_CREDENTIAL_ID", r"[A-Za-z0-9_-]{1,64}")
    if (credential == json.loads(secrets["PROGRAMMATIC_INGEST_POLICY"])["credentials"][0]["id"]
            or bearer == env.get("PRODUCTION_PROGRAMMATIC_INGEST_SMOKE_BEARER")):
        raise ValueError("Production fulfilment needs a separate ingest credential")
    pepper = secrets["NATIVE_REST_PEPPER_BASE64"]
    decoded = base64.urlsafe_b64decode(pepper + "=" * (-len(pepper) % 4))
    digest = hmac.new(decoded, bearer.encode("ascii"), hashlib.sha256).hexdigest()
    policy = {
        "environment": owner["library_scope"]["environment_id"],
        "library": owner["library_scope"]["library_id"],
        "configuration": env["PRIVATE_PLAYBACK_PRODUCTION_S3_CONFIGURATION"],
        "root_version": env["PRIVATE_PLAYBACK_PRODUCTION_ROOT_VERSION"],
        "credentials": [{"id": credential, "hmac_sha256": digest}],
    }
    return {"REQUEST_FULFILMENT_OWNER_ID": owner["owner_user_id"], "REQUEST_FULFILMENT_INGEST_BEARER": bearer,
            "REQUEST_FULFILMENT_INGEST_POLICY": json.dumps(policy, separators=(",", ":"), sort_keys=True)}


def music_source_secrets(env):
    provider = checked(env, "PRODUCTION_MUSIC_SOURCE_BASE_URL",
                       r"https://(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z](?:[a-z0-9-]{0,61}[a-z0-9])?")
    secrets = {"MUSIC_SOURCE_BASE_URL": provider,
               "MUSIC_SOURCE_API_KEY": checked(env, "PRODUCTION_MUSIC_SOURCE_API_KEY", r"[!-~]{1,253}"),
               "MUSIC_SOURCE_CALLBACK": env.get("PRODUCTION_MUSIC_SOURCE_CALLBACK") or "{}"}
    if env.get("PRODUCTION_REQUEST_SEED_KEY"):  # optional bearer for the seed feeder's owner-queue route
        secrets["REQUEST_SEED_KEY"] = checked(env, "PRODUCTION_REQUEST_SEED_KEY", r"[A-Za-z0-9_-]{32,128}")
    return secrets


def edge_plan(env):
    access = {"owner": {"domain": DOMAIN, "decision": "allow"}}
    return {
        "dns": {"name": DOMAIN, "type": "AAAA", "content": "100::", "ttl": 1, "proxied": True},
        "routes": [
            {"pattern": f"{DOMAIN}/*", "script": WEB},
            *({"pattern": f"{DOMAIN}{path}", "script": API} for path in API_PATHS),
        ],
        "access": access,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=("api", "stream", "mb", "kofra-storage", "edge"))
    parser.add_argument("--verified-hyperdrive-id", action="append", default=[])
    parser.add_argument("--kofra-secrets-file", type=Path)
    parser.add_argument("--api-secrets-file", type=Path)
    parser.add_argument("--owner-bootstrap-secrets-file", type=Path)
    args = parser.parse_args()
    targets = {"stream": stream_config, "kofra-storage": kofra_storage, "edge": edge_plan}
    try:
        if args.target == "api":
            result = api_config(os.environ, verified_hyperdrive_ids=args.verified_hyperdrive_id)
        elif args.target == "mb":
            result = mb_config(os.environ, verified_hyperdrive_ids=args.verified_hyperdrive_id)
        else:
            result = targets[args.target](os.environ)
        if args.api_secrets_file:
            if args.target != "api":
                raise ValueError("First-launch API secrets require the API target")
            secrets = first_launch_api_secrets(os.environ)
            os.umask(0o077)
            with args.api_secrets_file.open("x", encoding="ascii") as output:
                json.dump(secrets, output)
        if args.kofra_secrets_file:
            if args.target not in ("api", "stream"):
                raise ValueError("Kofra secrets require a Worker target")
            secrets = kofra_secrets(os.environ, args.target, result)
            if args.target == "api":
                secrets.update(owner_bootstrap_secrets(os.environ))
            os.umask(0o077)
            with args.kofra_secrets_file.open("x", encoding="ascii") as output:
                json.dump(secrets, output)
        if args.owner_bootstrap_secrets_file:
            if args.target != "api":
                raise ValueError("Owner bootstrap secrets require the API target")
            secrets = owner_bootstrap_secrets(os.environ)
            if secrets:
                os.umask(0o077)
                with args.owner_bootstrap_secrets_file.open("x", encoding="ascii") as output:
                    json.dump(secrets, output)
    except ValueError as error:
        sys.exit(str(error))
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
