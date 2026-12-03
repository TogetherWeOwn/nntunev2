"""Render the internal Stream Worker configuration for staging only."""

import json
import os
import re
import sys
import tomllib
from pathlib import Path

FIXTURE_BUCKET = "nntunev2-private-fixtures-staging"
KOFRA_STAGING_BUCKET = "nntune-staging"
UUID_V4 = r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}"
HTTPS_ORIGIN = r"https://[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]*[a-z0-9])?)+"
PRIVATE_SETTINGS = {
    "S3_CONFIGURATION": UUID_V4,
    "S3_BUCKET": rf"(?:{FIXTURE_BUCKET}|{KOFRA_STAGING_BUCKET})",
    "S3_ENDPOINT": HTTPS_ORIGIN,
    "S3_REGION": r"[a-z0-9][a-z0-9-]{0,62}",
    "ROOT_VERSION": UUID_V4,
}
API_SETTINGS = {"ENVIRONMENT": UUID_V4, "LIBRARY": UUID_V4, **{
    name: PRIVATE_SETTINGS[name] for name in ("S3_CONFIGURATION", "S3_BUCKET", "ROOT_VERSION")
}}
TRIAL_DATABASES = ("UPLOAD", "AUTH", "PUBLISH", "ENROLL")
ARMED_TRIAL_DATABASES = (*TRIAL_DATABASES, "APP")
TRIAL_IDENTITY_MODES = {"upload": TRIAL_DATABASES[:1], "all": TRIAL_DATABASES, "app": ("APP",)}
S3_SCOPE_FIELDS = ("CONFIGURATION", "BUCKET", "ENDPOINT", "REGION")
S3_SCOPE_KEY = "PRIVATE_PLAYBACK_STAGING_S3_CREDENTIAL_SCOPE"
S3_ENV_FLAG = "PRIVATE_PLAYBACK_S3_ENV_CREDENTIALS"
S3_CREDENTIALS = {"api": ("PRIVATE_TRIAL", "RW"), "stream": ("PRIVATE_PLAYBACK", "RO")}


def staging_provider(env):
    """Resolve the selected staging bucket without allowing a production target."""
    if env.get("PRIVATE_PLAYBACK_STAGING_S3_BUCKET") != KOFRA_STAGING_BUCKET:
        return env
    if env.get("KOFRA_S3_BUCKET") != KOFRA_STAGING_BUCKET:
        raise ValueError("KOFRA_S3_BUCKET must name the dedicated Kofra staging bucket")
    if env.get("KOFRA_S3_ENDPOINT") != "https://s3.kofra.app" or env.get("KOFRA_S3_REGION") not in ("auto", "us-east-1"):
        raise ValueError("Kofra staging requires the reviewed endpoint and region")
    return {
        **env,
        "PRIVATE_PLAYBACK_STAGING_S3_ENDPOINT": env.get("KOFRA_S3_ENDPOINT", ""),
        "PRIVATE_PLAYBACK_STAGING_S3_REGION": env.get("KOFRA_S3_REGION", ""),
    }


def credential_scope(env):
    return " ".join(env.get(f"PRIVATE_PLAYBACK_STAGING_S3_{name}", "") for name in S3_SCOPE_FIELDS)


def require_credential_scope(env):
    if env.get(S3_SCOPE_KEY) != credential_scope(env):
        raise ValueError("Kofra staging requires the validated credential scope")


def worker_credentials(env, worker):
    _, role = S3_CREDENTIALS[worker]
    key_id = env.get(f"KOFRA_S3_{role}_ACCESS_KEY_ID", "")
    secret = env.get(f"KOFRA_S3_{role}_SECRET_ACCESS_KEY", "")
    if not re.fullmatch(r"[a-zA-Z0-9]{1,128}", key_id) or not re.fullmatch(r"[!-~]{1,256}", secret):
        raise ValueError(f"Missing or invalid private staging S3 credentials for {worker}")
    return key_id, secret


def trial_env_credentials(env, armed):
    if not armed or env.get("PRIVATE_PLAYBACK_STAGING_S3_BUCKET") != KOFRA_STAGING_BUCKET:
        return False
    require_credential_scope(env)
    api, stream = (worker_credentials(env, worker) for worker in ("api", "stream"))
    if api[0] == stream[0] or api[1] == stream[1]:
        raise ValueError("Private staging S3 upload and playback require distinct credentials")
    return True


def write_worker_credentials(env, worker):
    stage = tomllib.loads(Path(f"workers/{worker}/wrangler.toml").read_text())["env"]["staging"]
    settings = stage["vars"]
    prefix, _ = S3_CREDENTIALS[worker]
    expected = " ".join((
        settings["PRIVATE_PLAYBACK_S3_CONFIGURATION"], settings["PRIVATE_PLAYBACK_S3_BUCKET"],
        settings[f"{prefix}_S3_ENDPOINT"], settings[f"{prefix}_S3_REGION"],
    ))
    if (stage["name"] != f"nntune-{worker}-staging" or settings.get("PRIVATE_PLAYBACK_ENABLED") != "true"
            or settings.get(S3_ENV_FLAG) != "true" or env.get(S3_SCOPE_KEY) != expected):
        raise ValueError("Private staging S3 credentials do not match the rendered Worker config")
    if (settings["PRIVATE_PLAYBACK_S3_BUCKET"] != KOFRA_STAGING_BUCKET
            or settings[f"{prefix}_S3_ENDPOINT"] != "https://s3.kofra.app"
            or settings[f"{prefix}_S3_REGION"] not in ("auto", "us-east-1")):
        raise ValueError("Kofra staging credentials require the reviewed target")
    key_id, secret = worker_credentials(env, worker)
    os.umask(0o077)
    with (Path(env["RUNNER_TEMP"]) / "private-staging-s3.json").open("x", encoding="ascii") as output:
        json.dump({f"{prefix}_S3_ENV_ACCESS_KEY_ID": key_id,
                   f"{prefix}_S3_ENV_SECRET_ACCESS_KEY": secret}, output)


def private_vars(env, settings):
    enabled = env.get("PRIVATE_PLAYBACK_STAGING_ENABLED", "")
    if enabled not in ("", "false", "true"):
        raise ValueError("PRIVATE_PLAYBACK_STAGING_ENABLED has an invalid value")
    if (enabled == "true") != (env.get("PRIVATE_MUSIC_STAGING_JOURNEY", "").lower() == "true"):
        raise ValueError("Arm private playback and the private journey together")
    if enabled != "true":
        return []
    lines = ['PRIVATE_PLAYBACK_ENABLED = "true"']
    for name, pattern in settings.items():
        key = f"PRIVATE_PLAYBACK_STAGING_{name}"
        value = env.get(key, "")
        if len(value) > 253 or not re.fullmatch(pattern, value):
            raise ValueError(f"{key} must name the dedicated staging setting")
        lines.append(f"PRIVATE_PLAYBACK_{name} = {json.dumps(value)}")
    if env.get("PRIVATE_PLAYBACK_STAGING_S3_BUCKET") == KOFRA_STAGING_BUCKET:
        require_credential_scope(env)
        lines.append(f'{S3_ENV_FLAG} = "true"')
    return lines


def identity_mode(env):
    mode = env.get("PRIVATE_TRIAL_IDENTITY_MODE", "")
    if mode and (mode not in TRIAL_IDENTITY_MODES or trial_upload(env)
                 or env.get("PRIVATE_PLAYBACK_STAGING_ENABLED", "") not in ("", "false")
                 or env.get("PRIVATE_MUSIC_STAGING_JOURNEY", "").lower() not in ("", "false")):
        raise ValueError("Private trial identity readback requires a valid mode and disarmed serving")
    return mode


def api_vars(env):
    if mode := identity_mode(env):
        return [f'PRIVATE_TRIAL_IDENTITY_MODE = "{mode}"']
    lines = private_vars(env, API_SETTINGS)
    prepare_mode = env.get("PRIVATE_TRIAL_PREPARE_MODE", "")
    if prepare_mode not in ("", "bootstrap", "restore") or (prepare_mode == "bootstrap" and not lines):
        raise ValueError("Private companion upload requires the armed staging bootstrap")
    if bool(lines) != trial_upload(env):
        raise ValueError("Arm private trial upload and staged playback together")
    if lines and (env.get("STREAM_SERVICE_STAGING") != "nntune-stream-staging"
                  or env.get("STREAM_STAGING_DEPLOY_ENABLED") != "true"):
        raise ValueError("Private API playback requires the staging Stream service and deploy lane")
    if lines:
        lines.append('PRIVATE_TRIAL_UPLOAD_ENABLED = "true"')
        if prepare_mode == "bootstrap":
            lines.append('PRIVATE_TRIAL_COMPANION_UPLOAD = "true"')
        for name in ("ENDPOINT", "REGION"):
            value = env.get(f"PRIVATE_PLAYBACK_STAGING_S3_{name}", "")
            if len(value) > 253 or not re.fullmatch(PRIVATE_SETTINGS[f"S3_{name}"], value):
                raise ValueError(f"PRIVATE_PLAYBACK_STAGING_S3_{name} is invalid")
            lines.append(f"PRIVATE_TRIAL_S3_{name} = {json.dumps(value)}")
    return lines


def trial_upload(env):
    value = env.get("PRIVATE_TRIAL_UPLOAD_STAGING_ENABLED", "")
    if value not in ("", "false", "true"):
        raise ValueError("PRIVATE_TRIAL_UPLOAD_STAGING_ENABLED has an invalid value")
    return value == "true"


def trial_db_bindings(env):
    mode = identity_mode(env)
    if not mode and not trial_upload(env):
        return []
    manifest = tomllib.loads(Path(__file__).with_name("binding_manifest.toml").read_text())
    existing = {
        binding.get(stage) for worker in manifest["worker"] for binding in worker.get("binding", [])
        if binding.get("type") == "hyperdrive" for stage in ("prod", "staging")
    }
    bindings = []
    roles = TRIAL_IDENTITY_MODES.get(mode, ARMED_TRIAL_DATABASES)
    for role in roles:
        name = f"PRIVATE_TRIAL_{role}_DB"
        value = env.get(f"{name}_STAGING_ID", "")
        if not re.fullmatch(r"[0-9a-f]{32}", value) or value in existing:
            raise ValueError(f"{name}_STAGING_ID needs a distinct scoped binding")
        existing.add(value)
        bindings.extend(("", "[[env.staging.hyperdrive]]", f'binding = "{name}"', f'id = "{value}"'))
    if mode:
        bindings.extend(("", "[env.staging.version_metadata]", 'binding = "PRIVATE_TRIAL_IDENTITY_VERSION"'))
    return bindings


def trial_preflight(env):
    armed = bool(api_vars(env))
    trial_db_bindings(env)
    source = tomllib.loads(Path("workers/stream/wrangler.toml").read_text())
    render(source, env)
    if armed:
        if (env.get("API_RP_ID_STAGING"), env.get("API_RP_ORIGIN_STAGING")) != (
            "staging.nntune.com", "https://staging.nntune.com",
        ):
            raise ValueError("Private trial requires the staging API RP ID and origin")
        manifest = tomllib.loads(Path(".github/scripts/binding_manifest.toml").read_text())
        api = next(worker for worker in manifest["worker"] if worker["name"] == "api")
        database = next(binding for binding in api["binding"] if binding["binding"] == "HYPERDRIVE")
        if env.get("HYPERDRIVE_ID_STAGING") != database["staging"]:
            raise ValueError("Private trial requires the pinned staging API database binding")
    return armed


def render(source, env):
    stage = source["env"]["staging"]
    bindings = {
        "name": "nntune-stream-staging",
        "durable_objects": {"bindings": [{"name": "NNTP_POOL", "class_name": "NntpPool"}]},
        "r2_buckets": [{"binding": "AUDIO_CACHE", "bucket_name": "nntunev2-audio-staging"}],
        "analytics_engine_datasets": [{"binding": "METER", "dataset": "nntune_meter"}],
        "services": [{"binding": "API", "service": "nntune-api-staging"}],
    }
    if any(stage.get(key) != value for key, value in bindings.items()):
        raise ValueError("Stream staging bindings differ from the checked-in contract")
    if source["main"] != "build/worker/shim.mjs" or source["migrations"] != [{
        "tag": "v1", "new_sqlite_classes": ["NntpPool"],
    }]:
        raise ValueError("Stream entrypoint or Durable Object migration changed")
    playback = private_vars(env, PRIVATE_SETTINGS)
    lines = [
        'name = "nntune-stream-staging"',
        f'main = {json.dumps(source["main"])}',
        f'compatibility_date = {json.dumps(source["compatibility_date"])}',
        "workers_dev = false", "preview_urls = false", "",
        "[observability]",
        "enabled = true",
        "head_sampling_rate = 1.0",
        "redact_query_string = true",
        "logs = { enabled = true, invocation_logs = true }",
        "traces = { enabled = true }", "",
        '[[migrations]]', 'tag = "v1"', 'new_sqlite_classes = ["NntpPool"]', "",
        '[env.staging]', 'name = "nntune-stream-staging"',
        "workers_dev = false", "preview_urls = false", "",
        'compatibility_flags = ["enable_request_signal"]',
        '[env.staging.vars]',
        'ENVIRONMENT = "staging"',
        *(playback or ['PRIVATE_PLAYBACK_ENABLED = "false"']),
    ]
    if playback:
        observation = env.get("PRIVATE_PLAYBACK_STAGING_READ_OBSERVATION", "")
        if observation:
            if not re.fullmatch(r"[0-9a-f]{32}:[0-9a-f]{64}", observation):
                raise ValueError("Invalid staged private read observation selector")
            lines.append(f"PRIVATE_PLAYBACK_READ_OBSERVATION = {json.dumps(observation)}")
        pipelined = env.get("PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE", "")
        if pipelined not in ("", "false", "true"):
            raise ValueError("PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE has an invalid value")
        if pipelined == "true":
            lines.append('PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE = "true"')
        lines.extend(("", "[env.staging.limits]", "subrequests = 132000"))
    for group, entries in bindings.items():
        if group == "name":
            continue
        path = "durable_objects.bindings" if group == "durable_objects" else group
        if group == "durable_objects":
            entries = entries["bindings"]
        for fields in entries:
            lines.extend(("", f"[[env.staging.{path}]]"))
            lines.extend(f"{key} = {json.dumps(value)}" for key, value in fields.items())
    return "\n".join(lines) + "\n"


if __name__ == "__main__":
    match sys.argv[1:]:
        case []:
            config = Path("wrangler.toml")
            config.write_text(render(tomllib.loads(config.read_text()), os.environ))
        case ["--api-vars"]:
            print("\n".join(api_vars(os.environ)))
        case ["--trial-db-bindings"]:
            print("\n".join(trial_db_bindings(os.environ)))
        case ["--trial-preflight"]:
            env = dict(os.environ)
            if (env.get("PRIVATE_PLAYBACK_STAGING_ENABLED") == "true"
                    and env.get("PRIVATE_PLAYBACK_STAGING_S3_BUCKET") == KOFRA_STAGING_BUCKET):
                env = staging_provider(env)
                env[S3_SCOPE_KEY] = credential_scope(env)
            armed = trial_preflight(env)
            env_credentials = trial_env_credentials(env, armed)
            print(f"browser_playback={int(armed)}")
            print(f"private_trial_upload={int(trial_upload(os.environ))}")
            if env_credentials:
                print(f"private_trial_s3_scope={env[S3_SCOPE_KEY]}")
        case ["--worker-s3-credentials", "api" | "stream" as worker]:
            write_worker_credentials(os.environ, worker)
        case _:
            raise SystemExit(2)
