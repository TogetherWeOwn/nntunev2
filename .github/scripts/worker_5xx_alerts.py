#!/usr/bin/env python3
from collections.abc import Callable, Mapping
from dataclasses import dataclass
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

_SCRIPTS_DIR = str(Path(__file__).resolve().parent)
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from json_boundary import (
    decode_json,
    dump_json,
    expect_object,
    object_keys,
    optional_list,
    optional_str,
    optional_value,
    require_bool,
    require_list,
    require_str,
)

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


@dataclass(frozen=True)
class WorkerBinding:
    name: str
    kind: str | None = None
    text: str | None = None


@dataclass(frozen=True)
class WorkerSettings:
    bindings: tuple[WorkerBinding, ...]


@dataclass(frozen=True)
class TailConsumer:
    service: str
    raw: dict[str, object]


@dataclass(frozen=True)
class WorkerScriptSettings:
    tail_consumers: tuple[TailConsumer, ...]


@dataclass(frozen=True)
class WorkerSchedule:
    cron: str


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


OPEN = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect()).open


def parse_worker_settings(
    raw: WorkerSettings | object,
    *,
    label: str = "Cloudflare worker settings",
) -> WorkerSettings:
    if isinstance(raw, WorkerSettings):
        return raw
    obj = expect_object(raw, label=label)
    entries = optional_list(obj, "bindings", label=label)
    bindings: list[WorkerBinding] = []
    for entry in entries:
        item = expect_object(entry, label=f"{label}.bindings[]")
        bindings.append(
            WorkerBinding(
                name=require_str(item, "name", label=f"{label}.bindings[]", non_empty=True),
                kind=optional_str(item, "type", label=f"{label}.bindings[]"),
                text=optional_str(item, "text", label=f"{label}.bindings[]"),
            )
        )
    return WorkerSettings(bindings=tuple(bindings))


def parse_script_settings(
    raw: WorkerScriptSettings | object,
    *,
    label: str = "Cloudflare script settings",
) -> WorkerScriptSettings:
    if isinstance(raw, WorkerScriptSettings):
        return raw
    obj = expect_object(raw, label=label)
    entries = optional_list(obj, "tail_consumers", label=label)
    consumers: list[TailConsumer] = []
    for entry in entries:
        item = expect_object(entry, label=f"{label}.tail_consumers[]")
        service = require_str(item, "service", label=f"{label}.tail_consumers[]", non_empty=True)
        consumers.append(
            TailConsumer(
                service=service,
                raw={key: optional_value(item, key) for key in object_keys(item)},
            )
        )
    return WorkerScriptSettings(tail_consumers=tuple(consumers))


def parse_schedules(raw: object, *, label: str = "Cloudflare schedules") -> tuple[WorkerSchedule, ...]:
    obj = expect_object(raw, label=label)
    entries = require_list(obj, "schedules", label=label)
    schedules: list[WorkerSchedule] = []
    for entry in entries:
        item = expect_object(entry, label=f"{label}.schedules[]")
        schedules.append(WorkerSchedule(cron=require_str(item, "cron", label=f"{label}.schedules[]", non_empty=True)))
    return tuple(schedules)


def parse_subdomain(raw: object) -> str:
    obj = expect_object(raw, label="Cloudflare subdomain response")
    return optional_str(obj, "subdomain", label="Cloudflare subdomain response") or ""


def api(method: str, path: str, body: object = None, *, missing: bool = False) -> object:
    account = os.environ["CLOUDFLARE_ACCOUNT_ID"]
    if not re.fullmatch(r"[a-f0-9]{32}", account):
        raise ValueError("Invalid Cloudflare account ID")
    request = urllib.request.Request(
        f"https://api.cloudflare.com/client/v4/accounts/{account}/workers/{path}",
        None if body is None else dump_json(body).encode(),
        {
            "Authorization": f"Bearer {os.environ['CLOUDFLARE_API_TOKEN']}",
            "Content-Type": "application/json",
        },
        method=method,
    )
    try:
        with OPEN(request, timeout=20) as response:
            raw = response.read()
    except urllib.error.HTTPError as error:
        if missing and error.code == 404:
            return None
        raise RuntimeError(f"Cloudflare {method} {path}: HTTP {error.code}") from None
    try:
        data = expect_object(decode_json(raw), label=f"Cloudflare {method} {path} response")
        success = require_bool(data, "success", label=f"Cloudflare {method} {path} response")
    except (ValueError, RecursionError) as exc:
        raise RuntimeError(f"Cloudflare {method} {path} malformed response: {exc}") from None
    if not success:
        raise RuntimeError(f"Cloudflare {method} {path} failed")
    return optional_value(data, "result")


def deploy(
    directory: Path,
    name: str,
    entry: str,
    config: str,
    bindings: Mapping[str, str],
    *,
    public: bool = False,
    logs: bool = False,
) -> None:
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
    secret_file.write_text(json.dumps(dict(bindings)))
    subprocess.run(
        [
            str(ROOT / "apps/web/node_modules/.bin/wrangler"),
            "deploy",
            "--config",
            str(path),
            "--secrets-file",
            str(secret_file),
        ],
        env={key: os.environ[key] for key in ("PATH", "HOME", "CLOUDFLARE_API_TOKEN", "CLOUDFLARE_ACCOUNT_ID")},
        check=True,
    )


def consumer(
    directory: Path,
    name: str,
    mode: str,
    *,
    canary: str | None = None,
    sha: str = "",
) -> None:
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


def attachments(script: str, target: str, enabled: bool) -> bool:
    path = f"scripts/{script}/script-settings"
    current = api("GET", path, missing=True)
    if current is None:
        return False
    previous = parse_script_settings(current, label=f"{script} script-settings").tail_consumers
    previous_raw = [item.raw for item in previous]
    updated_raw: list[dict[str, object]] = [item.raw for item in previous if item.service != target]
    if enabled:
        updated_raw.append({"service": target})
    if updated_raw != previous_raw:
        api("PATCH", path, {"tail_consumers": updated_raw})
    actual = parse_script_settings(api("GET", path), label=f"{script} script-settings").tail_consumers
    if (
        sum(item.service == target for item in actual) != int(enabled)
        or [item.raw for item in actual if item.service != target]
        != [item.raw for item in previous if item.service != target]
    ):
        raise RuntimeError(f"Unexpected Tail attachment state on {script}")
    return True


def owned(settings: WorkerSettings | Mapping[str, object]) -> bool:
    parsed = parse_worker_settings(settings)
    return any(binding.name == OWNER_VAR and binding.text == "true" for binding in parsed.bindings)


def canary_enabled(settings: WorkerSettings | Mapping[str, object]) -> bool:
    parsed = parse_worker_settings(settings)
    return any(binding.name == CONFIG for binding in parsed.bindings)


def delete_proof_worker(name: str) -> None:
    path = f"scripts/{name}"
    if name == PRODUCTION_PROOF:
        settings = api("GET", f"{path}/settings", missing=True)
        if settings is None:
            return
        if not owned(parse_worker_settings(settings, label=f"{name} settings")):
            raise RuntimeError("The production proof Worker name is already in use")
    api("DELETE", path, missing=True)
    if api("GET", f"{path}/settings", missing=True) is not None:
        raise RuntimeError(f"Proof Worker still exists: {name}")


def disarm() -> None:
    failed: list[str] = []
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


def arm(directory: Path) -> None:
    existing_raw = api("GET", f"scripts/{CONSUMER}/settings", missing=True)
    existing = None if existing_raw is None else parse_worker_settings(existing_raw, label=f"{CONSUMER} settings")
    if existing is not None and not owned(existing):
        raise RuntimeError("The production consumer name is already in use")
    if existing is not None and canary_enabled(existing):
        raise RuntimeError("Disarm the active playback canary before redeploying the 5xx consumer")
    if api("GET", f"scripts/{PRODUCTION_PROOF}/settings", missing=True) is not None:
        raise RuntimeError("A production proof Worker is still present. Run disarm before arming.")
    for script in REQUIRED + OPTIONAL:
        raw_settings = api("GET", f"scripts/{script}/script-settings", missing=script in OPTIONAL)
        if raw_settings is not None:
            parsed = parse_script_settings(raw_settings, label=f"{script} script-settings")
            if any(t.service == CONSUMER for t in parsed.tail_consumers):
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


def probe(origin: str, key: str, path: str) -> tuple[int, bytes]:
    # workers.dev can reject urllib's default user agent before the Worker runs.
    request = urllib.request.Request(
        f"{origin}{path}",
        headers={"Authorization": f"Bearer {key}", "User-Agent": "NNTuneAlertProof/1.0"},
    )
    try:
        with OPEN(request, timeout=10) as response:
            return response.status, response.read(64)
    except urllib.error.HTTPError as error:
        if error.code == 403:
            raise RuntimeError(f"workers.dev denied the proof request at {path} (HTTP 403)") from None
        return error.code, b""


def wait_for(check: Callable[[], object], seconds: float, failure: str) -> object:
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            if result := check():
                return result
        except (urllib.error.URLError, TimeoutError):
            pass
        time.sleep(2)
    raise RuntimeError(failure)


def proof(directory: Path, *, production: bool = False) -> None:
    script = PRODUCTION_PROOF if production else PROOF
    tail = CONSUMER if production else f"{PROOF}-alerts"
    disposable = (script,) if production else (script, tail)
    subdomain = parse_subdomain(api("GET", "subdomain"))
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
            parsed = parse_script_settings(
                api("GET", f"scripts/{script}/script-settings"),
                label=f"{script} script-settings",
            )
            if [item.service for item in parsed.tail_consumers] != [tail]:
                raise RuntimeError("Producer redeploy changed its Tail attachment")
        wait_for(lambda: probe(origin, key, "/")[0] == 204, 60, "Test site did not become ready")
        status, previous = probe(origin, key, "/receipt")
        if status != 200 or not re.fullmatch(rb"null|[1-9][0-9]{12}", previous):
            raise RuntimeError("Could not establish the synthetic delivery baseline")
        if probe(origin, key, "/burst")[0] != 503:
            raise RuntimeError("Synthetic response did not return 503")

        def accepted() -> int | None:
            status, body = probe(origin, key, "/receipt")
            if status == 200 and body != previous and re.fullmatch(rb"[1-9][0-9]{12}", body):
                return int(body)
            return None

        receipt = wait_for(accepted, 120, "No confirmed Discord delivery after one 503 response")
        print(f"Discord accepted the {script} synthetic 503 alert (receipt {receipt} ms UTC)")
    finally:
        failed: list[str] = []
        for name in disposable:
            try:
                delete_proof_worker(name)
            except Exception:
                failed.append(name)
        if failed:
            raise RuntimeError(f"Test site cleanup failed: {', '.join(failed)}")
        print(f"Verified disposable Workers deleted: {', '.join(disposable)}")


def canary_settings(name: str) -> WorkerSettings | None:
    raw = api("GET", f"scripts/{name}/settings", missing=True)
    if raw is None:
        return None
    parsed = parse_worker_settings(raw, label=f"{name} settings")
    if not owned(parsed):
        raise RuntimeError(f"Unowned Worker: {name}")
    return parsed


def canary_schedules(name: str) -> list[str]:
    return [item.cron for item in parse_schedules(api("GET", f"scripts/{name}/schedules"), label=f"{name} schedules")]


def verify_canary(name: str, sha: str) -> None:
    value = canary_settings(name)
    if value is None or canary_schedules(name) != [CRON]:
        raise RuntimeError("Canary schedule readback disagrees with deployment")
    bindings = {binding.name: binding for binding in value.bindings}
    sha_binding = bindings.get("MUSIC_CANARY_BUILD_SHA")
    enabled_binding = bindings.get("MUSIC_CANARY_ENABLED")
    config_binding = bindings.get(CONFIG)
    if (
        sha_binding is None
        or sha_binding.text != sha
        or enabled_binding is None
        or enabled_binding.text != "true"
        or config_binding is None
        or config_binding.kind != "secret_text"
    ):
        raise RuntimeError("Canary build, flag or secret readback disagrees with deployment")
    print(f"{name}: verified enabled on {sha}")


def disarm_canary() -> None:
    api("PUT", f"scripts/{CONSUMER}/schedules", [])
    api("DELETE", f"scripts/{CONSUMER}/secrets/{CONFIG}", missing=True)
    if canary_schedules(CONSUMER):
        raise RuntimeError("Canary disarm did not clear the schedule and credential")
    settings = canary_settings(CONSUMER)
    if settings is None or canary_enabled(settings):
        raise RuntimeError("Canary disarm did not clear the schedule and credential")
    print(f"{CONSUMER}: verified disabled")


def launch_canary(
    directory: Path,
    name: str,
    mode: str,
    sha: str,
    rollback: Callable[[], None],
) -> None:
    value = os.environ.get(CONFIG, "")
    if not 0 < len(value) <= 2048:
        raise RuntimeError("Missing or invalid dedicated canary configuration")
    try:
        consumer(directory, name, mode, canary=value, sha=sha)
        verify_canary(name, sha)
    except Exception:
        rollback()
        raise


def production_canary(directory: Path, phase: str, sha: str) -> None:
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


def clean_canary_stage() -> None:
    if canary_settings(STAGE) is not None:
        delete_proof_worker(STAGE)
    print(f"{STAGE}: verified deleted")


def stage_canary(directory: Path, sha: str) -> None:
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
