"""Render arm versions for the disposable first-launch canary."""

import json
import os
import runpy
import time
import urllib.request
from pathlib import Path

from staging_admission import require

ENDPOINT = "https://smoke-origin.nntune.com"
BUCKET = "nntune-prod-smoke"
TRIAL_DATABASES = ("APP", "UPLOAD", "AUTH", "PUBLISH", "ENROLL")
APP_SECRETS = ("SESSION_SECRET_BASE64", "VAULT_KEK_BASE64", "EMAIL_API_KEY", "EMAIL_WEBHOOK_URL")
PLAY_SECRETS = ("PRIVATE_PLAYBACK_ROOT_KEY", "PRIVATE_PLAYBACK_CUSTODY_SECRET", "PLAY_GRANT_SECRET", "METER_SINK_SECRET")
TRIAL_SECRETS = ("PRIVATE_TRIAL_UPLOAD_TARGET", "PRIVATE_LISTENING_COHORT", "PRIVATE_TRIAL_UPLOAD_BEARER",
                 "PRIVATE_TRIAL_UPLOAD_PEPPER", "PRIVATE_TRIAL_UPLOAD_PEPPER_VERSION", "PRIVATE_TRIAL_MIRROR_EVIDENCE",
                 "PRIVATE_TRIAL_S3_ENV_ACCESS_KEY_ID", "PRIVATE_TRIAL_S3_ENV_SECRET_ACCESS_KEY")
COMPANION_KEYS = {"PRIVATE_TRIAL_UPLOAD_TARGET", "PRIVATE_TRIAL_UPLOAD_BEARER", "PRIVATE_TRIAL_MIRROR_EVIDENCE"}


def main(env):
    source = runpy.run_path(str(Path(__file__).with_name("production-launch-config.py")))
    plan = json.loads(env["PRODUCTION_SMOKE_PREPARATION"])
    now = int(time.time())
    require(plan["sha"] == env["DEPLOY_SHA"] and plan["account"] == env["CLOUDFLARE_ACCOUNT_ID"]
            and now < plan["expiresAt"] <= now + 1800, "Invalid synthetic version approval")
    checked = source["checked"]
    app_db = checked(env, "PRODUCTION_API_HYPERDRIVE_ID", source["HYPERDRIVE_ID"])
    db_host = checked(env, "PRODUCTION_DB_HOST", r"[a-z0-9.-]+\.psdb\.cloud")
    runtime_login = checked(env, "PRODUCTION_DB_RUNTIME_LOGIN", r"[a-z0-9_-]+\.[a-z0-9][a-z0-9-]*")
    # PlanetScale uses the branch-qualified login for startup and reports the bare SQL role.
    branch = runtime_login.split(".")[1]
    configs = {f"PRIVATE_TRIAL_{name}_DB": checked(plan["hyperdrive"], name, source["HYPERDRIVE_ID"])
               for name in TRIAL_DATABASES}
    require(len(set(configs.values())) == 5 and app_db not in configs.values(), "Synthetic Hyperdrive IDs overlap")
    for binding, config_id in configs.items():
        role = checked(plan["apiSecrets"], binding + "_ROLE", r"[a-z_][a-z0-9_]{0,62}")
        path = f"https://api.cloudflare.com/client/v4/accounts/{plan['account']}/hyperdrive/configs/{config_id}"
        request = urllib.request.Request(path, headers={"Authorization": "Bearer " + env["CLOUDFLARE_API_TOKEN"]})
        with urllib.request.urlopen(request, timeout=8) as response:
            data = json.load(response)["result"]
        require(data["id"] == config_id and data["origin"]["database"] == "nntunev2_production_smoke"
                and data["origin"]["host"] == db_host and data["origin"]["port"] == 5432
                and data["origin"]["user"] == f"{role}.{branch}" and data["caching"]["disabled"] is True
                and data["mtls"]["sslmode"] == "verify-full"
                and data["mtls"]["ca_certificate_id"] == env["PRODUCTION_DB_CA_CERTIFICATE_ID"],
                "Synthetic database scope or TLS differs")
    api = source["api_config"](env, verified_hyperdrive_ids=[app_db])
    stream = source["stream_config"](env)
    common = {"ENVIRONMENT": "production", "BUILD_SHA": env["DEPLOY_SHA"], "PRIVATE_PLAYBACK_ENABLED": "true",
              "PRIVATE_PLAYBACK_S3_BUCKET": BUCKET, "PRIVATE_PLAYBACK_S3_ENV_CREDENTIALS": "true",
              "PRIVATE_PRODUCTION_SMOKE_SCOPE": checked(plan, "scope", r"[a-f0-9]{32}")}
    common.update({f"PRIVATE_PLAYBACK_{name}": checked(plan, name, source["UUID_V4"])
                   for name in ("LIBRARY", "S3_CONFIGURATION", "ROOT_VERSION")})
    off = {**stream, "vars": {**stream["vars"], "BUILD_SHA": env["DEPLOY_SHA"]}}
    stream["vars"].update(common, PRIVATE_PLAYBACK_S3_ENDPOINT=ENDPOINT, PRIVATE_PLAYBACK_S3_REGION="us-east-1",
                          PRIVATE_PLAYBACK_READ_OBSERVATION=checked(plan, "observation", r"[a-f0-9]{32}:[a-f0-9]{64}"))
    api["vars"].update(common, PRIVATE_TRIAL_UPLOAD_ENABLED="true", PRIVATE_TRIAL_S3_ENDPOINT=ENDPOINT,
                       PRIVATE_TRIAL_S3_REGION="us-east-1",
                       PRIVATE_PLAYBACK_ENVIRONMENT=checked(plan, "ENVIRONMENT", source["UUID_V4"]))
    api["hyperdrive"].extend({"binding": name, "id": value} for name, value in configs.items())
    api["services"] = [{"binding": "STREAM", "service": "nntune-stream"}]
    deadline = {"PRIVATE_PRODUCTION_SMOKE_EXPIRES_AT": str(plan["expiresAt"])}
    api_keys = (*PLAY_SECRETS, *TRIAL_SECRETS, *(name + "_ROLE" for name in configs))
    api_secrets = {**{name: env[name] for name in APP_SECRETS},
                   **{name: plan["apiSecrets"][name] for name in api_keys}, **deadline,
                   "PRIVATE_TRIAL_DATABASE_OID": str(plan["databaseOid"])}
    companion_overrides = plan["companionApiSecrets"]
    require(isinstance(companion_overrides, dict) and companion_overrides.keys() == COMPANION_KEYS
            and all(isinstance(value, str) and value for value in companion_overrides.values()),
            "Invalid companion upload custody")
    measured_target = json.loads(api_secrets["PRIVATE_TRIAL_UPLOAD_TARGET"])
    companion_target = json.loads(companion_overrides["PRIVATE_TRIAL_UPLOAD_TARGET"])
    require(all(isinstance(measured_target[key], str) and measured_target[key]
                and isinstance(companion_target[key], str) and companion_target[key]
                and measured_target[key] != companion_target[key]
                for key in ("job_id", "session_id", "object_id", "generation_id", "map_id", "credential_id")),
            "Synthetic upload targets overlap")
    companion = {**api, "vars": {**api["vars"], "PRIVATE_TRIAL_COMPANION_UPLOAD": "true"}}
    stream_secrets = {name: plan["streamSecrets"][name] for name in
                      (*PLAY_SECRETS, "PRIVATE_PLAYBACK_S3_ENV_ACCESS_KEY_ID", "PRIVATE_PLAYBACK_S3_ENV_SECRET_ACCESS_KEY")}
    require(all(api_secrets[name] == stream_secrets[name] for name in PLAY_SECRETS), "Smoke playback keys differ")
    for name, config in (("api", api), ("api-companion", companion), ("stream", stream), ("stream-off", off)):
        config["main"] = str(Path.cwd() / "workers" / name.split("-")[0] / "build/worker/shim.mjs")
        (Path(env["RUNNER_TEMP"]) / f"smoke-{name}.json").write_text(json.dumps(config))
    for name, secrets in (("api", api_secrets), ("api-companion", {**api_secrets, **companion_overrides}),
                          ("stream", {**stream_secrets, **deadline})):
        require(all(isinstance(value, str) and value for value in secrets.values()), "Missing smoke version secret")
        (Path(env["RUNNER_TEMP"]) / f"smoke-{name}-secrets.json").write_text(json.dumps(secrets))


if __name__ == "__main__":
    try:
        main(os.environ)
    except Exception:
        raise SystemExit("Protected smoke version inputs refused") from None
