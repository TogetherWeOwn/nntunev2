#!/usr/bin/env python3
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parents[2]
PROOF = "ts-nntunev2-cx5xx"
PRODUCTION_PROOF = "ts-nntunev2-cx5xxprod"
CONSUMER = "nntune-alerts-production"
STAGE = "ts-nntunev2-musiccanary"
CONFIG = "MUSIC_CANARY_CONFIG"
CRON = "*/5 * * * *"
OWNER_VAR = "NNTUNE_5XX_ALERT_OWNER"
REQUIRED = ("nntune-api", "nntune-web", "nntune-stream", "nntune-dropbox-production", "nntune-mail-relay")
OPTIONAL = ("nntune-ingest", "nntune-mb-production")


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


OPEN = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect()).open


def api(method, path, body=None, *, missing=False):
    account = os.environ["CLOUDFLARE_ACCOUNT_ID"]
    if not re.fullmatch(r"[a-f0-9]{32}", account):
        raise ValueError("Invalid Cloudflare account ID")
    request = urllib.request.Request(
        f"https://api.cloudflare.com/client/v4/accounts/{account}/workers/{path}",
        None if body is None else json.dumps(body).encode(),
        {"Authorization": f"Bearer {os.environ['CLOUDFLARE_API_TOKEN']}",
         "Content-Type": "application/json"},
        method=method,
    )
    try:
        with OPEN(request, timeout=20) as response:
            data = json.load(response)
    except urllib.error.HTTPError as error:
        if missing and error.code == 404:
            return None
        raise RuntimeError(f"Cloudflare {method} {path}: HTTP {error.code}") from None
    if not data.get("success"):
        raise RuntimeError(f"Cloudflare {method} {path} failed")
    return data.get("result")


def deploy(directory, name, entry, config, bindings, *, public=False, logs=False):
    path = directory / "wrangler.toml"
    main = ROOT / "workers/observability" / entry
    path.write_text(
        f'name = "{name}"\nmain = "{main}"\ncompatibility_date = "2026-10-01"\n'
        f'workers_dev = {str(public).lower()}\npreview_urls = false\nsend_metrics = false\n'
        f'{config}\n[observability]\nenabled = {str(logs).lower()}\n'
        f'[observability.logs]\nenabled = {str(logs).lower()}\ninvocation_logs = false\n'
        '[observability.traces]\nenabled = false\n'
    )
    secret_file = directory / "worker-secrets.json"
    secret_file.write_text(json.dumps(bindings))
    subprocess.run(
        [str(ROOT / "apps/web/node_modules/.bin/wrangler"), "deploy",
         "--config", str(path), "--secrets-file", str(secret_file)],
        env={key: os.environ[key] for key in ("PATH", "HOME", "CLOUDFLARE_API_TOKEN", "CLOUDFLARE_ACCOUNT_ID")},
        check=True,
    )


def consumer(directory, name, mode, *, canary=None, sha=""):
    webhook = os.environ.get("OPS_ALERT_WEBHOOK_URL", "")
    if not re.fullmatch(r"https://discord\.com/api/webhooks/[0-9]{1,32}/[A-Za-z0-9_-]{1,256}", webhook):
        raise RuntimeError("Missing or invalid Discord alert binding")
    enabled = canary is not None
    bindings = {"OPS_ALERT_WEBHOOK_URL": webhook}
    if enabled:
        bindings[CONFIG] = canary
    deploy(directory, name, "worker-5xx.mjs", f"""
[triggers]
crons = {json.dumps([CRON] if enabled else [])}
[[durable_objects.bindings]]
name = "BURSTS"
class_name = "Worker5xxBurst"
[[durable_objects.bindings]]
name = "MUSIC_CANARY_STATE"
class_name = "MusicCanary"
[[migrations]]
tag = "v1"
new_sqlite_classes = ["Worker5xxBurst"]
[[migrations]]
tag = "v2"
new_sqlite_classes = ["MusicCanary"]
[vars]
{OWNER_VAR} = "true"
ALERT_MODE = "{mode}"
LOGS_ACCOUNT_ID = "{os.environ['CLOUDFLARE_ACCOUNT_ID']}"
MUSIC_CANARY_ENABLED = "{str(enabled).lower()}"
MUSIC_CANARY_BUILD_SHA = "{sha}"
""", bindings, public=enabled and mode == "test", logs=enabled)


def attachments(script, target, enabled):
    path = f"scripts/{script}/script-settings"
    current = api("GET", path, missing=True)
    if current is None:
        return False
    previous = current.get("tail_consumers") or []
    updated = [item for item in previous if item["service"] != target]
    if enabled:
        updated.append({"service": target})
    if updated != previous:
        api("PATCH", path, {"tail_consumers": updated})
    actual = api("GET", path).get("tail_consumers") or []
    if (sum(item["service"] == target for item in actual) != int(enabled)
            or [item for item in actual if item["service"] != target]
            != [item for item in previous if item["service"] != target]):
        raise RuntimeError(f"Unexpected Tail attachment state on {script}")
    return True


def owned(settings):
    return any(binding.get("name") == OWNER_VAR and binding.get("text") == "true"
               for binding in (settings.get("bindings") or []))


def canary_enabled(settings):
    return any(binding.get("name") == CONFIG for binding in settings["bindings"])


def delete_proof_worker(name):
    path = f"scripts/{name}"
    if name == PRODUCTION_PROOF:
        settings = api("GET", f"{path}/settings", missing=True)
        if settings is None:
            return
        if not owned(settings):
            raise RuntimeError("The production proof Worker name is already in use")
    api("DELETE", path, missing=True)
    if api("GET", f"{path}/settings", missing=True) is not None:
        raise RuntimeError(f"Proof Worker still exists: {name}")


def disarm():
    failed = []
    for script in REQUIRED + OPTIONAL:
        try:
            print(f"{script}: {'detached' if attachments(script, CONSUMER, False) else 'absent'}")
        except Exception:
            failed.append(script)
    try:
        delete_proof_worker(PRODUCTION_PROOF)
        print(f"{PRODUCTION_PROOF}: absent")
    except Exception:
        failed.append(PRODUCTION_PROOF)
    if failed:
        raise RuntimeError(f"Rollback unverified: {', '.join(failed)}")


def arm(directory):
    existing = api("GET", f"scripts/{CONSUMER}/settings", missing=True)
    if existing is not None and not owned(existing):
        raise RuntimeError("The production consumer name is already in use")
    if existing is not None and canary_enabled(existing):
        raise RuntimeError("Disarm the active playback canary before redeploying the 5xx consumer")
    if api("GET", f"scripts/{PRODUCTION_PROOF}/settings", missing=True) is not None:
        raise RuntimeError("A production proof Worker is still present. Run disarm before arming.")
    for script in REQUIRED + OPTIONAL:
        settings = api("GET", f"scripts/{script}/script-settings", missing=script in OPTIONAL)
        if settings and any(t["service"] == CONSUMER for t in (settings.get("tail_consumers") or [])):
            raise RuntimeError("Disarm the active consumer before a new arm")
    consumer(directory, CONSUMER, "production")
    try:
        for script in REQUIRED + OPTIONAL:
            present = attachments(script, CONSUMER, True)
            if not present and script in REQUIRED:
                raise RuntimeError(f"Required Worker disappeared: {script}")
            print(f"{script}: {'attached' if present else 'absent'}")
        proof(directory, production=True)
    except Exception:
        disarm()
        raise


def probe(origin, key, path):
    # workers.dev can reject urllib's default user agent before the Worker runs.
    request = urllib.request.Request(
        f"{origin}{path}", headers={"Authorization": f"Bearer {key}", "User-Agent": "NNTuneAlertProof/1.0"},
    )
    try:
        with OPEN(request, timeout=10) as response:
            return response.status, response.read(64)
    except urllib.error.HTTPError as error:
        if error.code == 403:
            raise RuntimeError(f"workers.dev denied the proof request at {path} (HTTP 403)") from None
        return error.code, b""


def wait_for(check, seconds, failure):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            if result := check():
                return result
        except (urllib.error.URLError, TimeoutError):
            pass
        time.sleep(2)
    raise RuntimeError(failure)


def proof(directory, *, production=False):
    script = PRODUCTION_PROOF if production else PROOF
    tail = CONSUMER if production else f"{PROOF}-alerts"
    disposable = (script,) if production else (script, tail)
    subdomain = api("GET", "subdomain").get("subdomain", "")
    if not re.fullmatch(r"[a-z0-9-]+", subdomain):
        raise RuntimeError("No Workers.dev subdomain")
    for name in disposable:
        if api("GET", f"scripts/{name}/settings", missing=True) is not None:
            raise RuntimeError(f"Test site already exists: {name}")
    origin = f"https://{script}.{subdomain}.workers.dev"
    key = secrets.token_urlsafe(32)
    try:
        if not production:
            consumer(directory, tail, "test")
        config = f"""
[vars]
PROBE_SCRIPT = "{script}"
{OWNER_VAR} = "true"
[[durable_objects.bindings]]
name = "BURSTS"
class_name = "Worker5xxBurst"
script_name = "{tail}"
"""
        producer = (directory, script, "worker-5xx-proof.mjs", config, {"PROBE_KEY": key})
        deploy(*producer, public=True)
        if not attachments(script, tail, True):
            raise RuntimeError("Test producer missing before attachment")
        if not production:
            deploy(*producer, public=True)
            settings = api("GET", f"scripts/{script}/script-settings")
            if [item["service"] for item in (settings.get("tail_consumers") or [])] != [tail]:
                raise RuntimeError("Producer redeploy changed its Tail attachment")
        wait_for(lambda: probe(origin, key, "/")[0] == 204, 60, "Test site did not become ready")
        status, previous = probe(origin, key, "/receipt")
        if status != 200 or not re.fullmatch(rb"null|[1-9][0-9]{12}", previous):
            raise RuntimeError("Could not establish the synthetic delivery baseline")
        if probe(origin, key, "/burst")[0] != 503:
            raise RuntimeError("Synthetic response did not return 503")

        def accepted():
            status, body = probe(origin, key, "/receipt")
            if status == 200 and body != previous and re.fullmatch(rb"[1-9][0-9]{12}", body):
                return int(body)

        receipt = wait_for(accepted, 120, "No confirmed Discord delivery after one 503 response")
        print(f"Discord accepted the {script} synthetic 503 alert (receipt {receipt} ms UTC)")
    finally:
        failed = []
        for name in disposable:
            try:
                delete_proof_worker(name)
            except Exception:
                failed.append(name)
        if failed:
            raise RuntimeError(f"Test site cleanup failed: {', '.join(failed)}")
        print(f"Verified disposable Workers deleted: {', '.join(disposable)}")


def canary_settings(name):
    value = api("GET", f"scripts/{name}/settings", missing=True)
    if value is not None and not owned(value):
        raise RuntimeError(f"Unowned Worker: {name}")
    return value


def canary_schedules(name):
    return [item["cron"] for item in api("GET", f"scripts/{name}/schedules")["schedules"]]


def verify_canary(name, sha):
    value = canary_settings(name)
    if value is None or canary_schedules(name) != [CRON]:
        raise RuntimeError("Canary schedule readback disagrees with deployment")
    bindings = {binding["name"]: binding for binding in value["bindings"]}
    if (bindings.get("MUSIC_CANARY_BUILD_SHA", {}).get("text") != sha
            or bindings.get("MUSIC_CANARY_ENABLED", {}).get("text") != "true"
            or bindings.get(CONFIG, {}).get("type") != "secret_text"):
        raise RuntimeError("Canary build, flag or secret readback disagrees with deployment")
    print(f"{name}: verified enabled on {sha}")


def disarm_canary():
    api("PUT", f"scripts/{CONSUMER}/schedules", [])
    api("DELETE", f"scripts/{CONSUMER}/secrets/{CONFIG}", missing=True)
    if canary_schedules(CONSUMER) or canary_enabled(canary_settings(CONSUMER)):
        raise RuntimeError("Canary disarm did not clear the schedule and credential")
    print(f"{CONSUMER}: verified disabled")


def launch_canary(directory, name, mode, sha, rollback):
    value = os.environ.get(CONFIG, "")
    if not 0 < len(value) <= 2048:
        raise RuntimeError("Missing or invalid dedicated canary configuration")
    try:
        consumer(directory, name, mode, canary=value, sha=sha)
        verify_canary(name, sha)
    except Exception:
        rollback()
        raise


def production_canary(directory, phase, sha):
    value = canary_settings(CONSUMER)
    if value is None:
        raise RuntimeError("Production 5xx alerts Worker must be deployed first")
    if canary_schedules(CONSUMER) not in ([], [CRON]):
        raise RuntimeError("Unexpected schedules on the production alerts Worker")
    if phase == "canary-disarm":
        disarm_canary()
        return
    if canary_enabled(value):
        raise RuntimeError("Canary is already enabled. Disarm before replacing its configuration.")
    launch_canary(directory, CONSUMER, "production", sha, disarm_canary)


def clean_canary_stage():
    if canary_settings(STAGE) is not None:
        delete_proof_worker(STAGE)
    print(f"{STAGE}: verified deleted")


def stage_canary(directory, sha):
    if canary_settings(STAGE) is not None:
        raise RuntimeError("Disposable canary Worker already exists")
    launch_canary(directory, STAGE, "test", sha, clean_canary_stage)


if __name__ == "__main__":
    phase = sys.argv[1]
    with tempfile.TemporaryDirectory(prefix="nntune-worker-5xx-") as directory:
        if phase == "proof":
            proof(Path(directory))
        elif phase == "arm":
            arm(Path(directory))
        elif phase == "disarm":
            disarm()
        elif phase in {"canary-arm", "canary-disarm", "stage", "stage-clean"}:
            sha = sys.argv[2]
            if not re.fullmatch(r"[0-9a-f]{40}", sha):
                sys.exit("A full build SHA is required")
            if phase == "stage":
                stage_canary(Path(directory), sha)
            elif phase == "stage-clean":
                clean_canary_stage()
            else:
                production_canary(Path(directory), phase, sha)
        else:
            sys.exit("Unknown alert phase")
