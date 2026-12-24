from collections.abc import Callable, Mapping, Sequence
from email.message import Message
import json
import os
from pathlib import Path
import re
import sys
import time
from typing import TypedDict
import urllib.error
import urllib.request

_SCRIPTS_DIR = str(Path(__file__).resolve().parents[1] / ".github" / "scripts")
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from json_boundary import (
    JsonObject,
    JsonValue,
    decode_json,
    dump_json,
    expect_list,
    expect_object,
    has_field,
    object_keys,
    optional_bool,
    optional_list,
    optional_str,
    optional_value,
    require_bool,
    require_field,
    require_int,
    require_list,
    require_object,
    require_str,
)

NAME = "nntune-mail-relay"
API = "https://api.cloudflare.com/client/v4"
SHA = re.compile(r"[0-9a-f]{40}")
REFERENCE = re.compile(r"[0-9a-f]{16}")
BEARER = re.compile(r"[0-9a-f]{64}")
VERSION = re.compile(r"[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}")
SECRETS = ("MAIL_RELAY_BEARER", "MAIL_RELAY_RECIPIENT")
# Settings a deploy would reset if they were set live and left out of the config: refuse rather than lose them.
EXTRAS_DEFAULT: dict[str, tuple[object, ...]] = {
    "placement": ({}, None),
    "tail_consumers": ([], None),
    "logpush": (False, None),
    "limits": ({}, None),
}
KEPT = ("compatibility_date", "compatibility_flags", "observability", "extras", "subdomain", "domains")
OBSERVABILITY: dict[str, object] = {
    "enabled": True,
    "head_sampling_rate": 1,
    "redact_query_string": True,
    "logs": {"enabled": True, "head_sampling_rate": 1, "invocation_logs": True, "persist": True},
    "traces": {"enabled": True, "head_sampling_rate": 1, "persist": True},
}
SEND_PAYLOAD = {
    "to": "not-the-owner@example.invalid",
    "token": "A" * 43,
    "magic_link": "https://nntune.com/auth/magic?token=" + "A" * 43,
}


class Refused(Exception):
    pass


class SubdomainState(TypedDict):
    enabled: bool
    previews_enabled: bool


class LiveRelayState(TypedDict):
    compatibility_date: str
    compatibility_flags: list[JsonValue]
    observability: object
    extras: dict[str, object]
    bindings: list[dict[str, object]]
    subdomain: SubdomainState
    domains: list[str]
    deployment_id: str
    version_id: str
    endpoint: str


class RenderedConfig(TypedDict):
    name: str
    main: str
    compatibility_date: str
    compatibility_flags: list[JsonValue]
    workers_dev: bool
    preview_urls: bool
    observability: object
    vars: dict[str, str]
    send_email: list[dict[str, str | None]]


def require(condition: object, message: str) -> None:
    if not condition:
        raise Refused(message)


def _decode_json_object(raw: str | bytes | bytearray, *, label: str) -> JsonObject:
    try:
        decoded = decode_json(raw)
    except (ValueError, RecursionError) as exc:
        raise Refused(f"{label} is not valid JSON: {exc}") from None
    return expect_object(decoded, label=label, error=Refused)


def cloudflare(path: str, method: str = "GET", body: object = None) -> JsonObject:
    request = urllib.request.Request(
        API + path,
        method=method,
        data=None if body is None else json.dumps(body).encode(),
        headers={
            "Authorization": "Bearer " + os.environ["CLOUDFLARE_API_TOKEN"],
            "Content-Type": "application/json",
            "User-Agent": "nntune-release/1",
        },
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            raw = response.read()
    except urllib.error.HTTPError as error:
        raise Refused(f"Cloudflare refused {method} {path} with HTTP {error.code}") from None
    document = _decode_json_object(raw, label=f"Cloudflare {method} {path}")
    require(
        require_bool(document, "success", label=f"Cloudflare {method} {path}", error=Refused) is True,
        f"Cloudflare did not accept {method} {path}",
    )
    return document


def _plain(value: JsonValue) -> object:
    if isinstance(value, JsonObject):
        return {key: _plain(optional_value(value, key)) for key in object_keys(value)}
    if isinstance(value, list):
        return [_plain(item) for item in value]
    return value


def _cf_result_object(raw: object, *, label: str) -> JsonObject:
    envelope = expect_object(raw, label=label, error=Refused)
    return require_object(envelope, "result", label=label, error=Refused)


def _cf_result_list(raw: object, *, label: str) -> list[JsonValue]:
    envelope = expect_object(raw, label=label, error=Refused)
    return require_list(envelope, "result", label=label, error=Refused)


def read_live(fetch: Callable[..., object] = cloudflare, account: str | None = None) -> LiveRelayState:
    account = account or os.environ["CLOUDFLARE_ACCOUNT_ID"]
    script = f"/accounts/{account}/workers/scripts/{NAME}"
    settings = _cf_result_object(fetch(script + "/settings"), label="settings response")
    deployments_result = _cf_result_object(fetch(script + "/deployments"), label="deployments response")
    deployments = require_list(deployments_result, "deployments", label="deployments result", error=Refused)
    require(deployments, "The relay has no deployment")
    serving = expect_object(deployments[0], label="serving deployment", error=Refused)
    versions = require_list(serving, "versions", label="serving deployment", error=Refused)
    require(len(versions) == 1, "The relay is not on one version at 100%")
    serving_version = expect_object(versions[0], label="serving version", error=Refused)
    percentage = require_int(serving_version, "percentage", label="serving version", error=Refused)
    require(percentage == 100, "The relay is not on one version at 100%")
    edge = _cf_result_object(fetch(script + "/subdomain"), label="script subdomain response")
    domains_raw = _cf_result_list(
        fetch(f"/accounts/{account}/workers/domains?service={NAME}"),
        label="domains response",
    )
    subdomain_result = _cf_result_object(
        fetch(f"/accounts/{account}/workers/subdomain"),
        label="workers subdomain response",
    )
    hostname = optional_str(subdomain_result, "subdomain", label="workers subdomain", error=Refused) or ""
    require(re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", hostname), "The Workers subdomain is missing")
    raw_bindings = require_list(settings, "bindings", label="settings", error=Refused)
    parsed_bindings: list[tuple[str, dict[str, object]]] = []
    for entry in raw_bindings:
        binding = expect_object(entry, label="settings.bindings[]", error=Refused)
        name = require_str(binding, "name", label="settings.bindings[]", non_empty=True, error=Refused)
        parsed_bindings.append((name, {key: _plain(optional_value(binding, key)) for key in object_keys(binding)}))
    parsed_bindings.sort(key=lambda pair: pair[0])
    domains = sorted(
        optional_str(expect_object(row, label="domain entry", error=Refused), "hostname", label="domain entry", error=Refused)
        or ""
        for row in domains_raw
    )
    return {
        "compatibility_date": require_str(settings, "compatibility_date", label="settings", non_empty=True, error=Refused),
        "compatibility_flags": optional_list(settings, "compatibility_flags", label="settings", error=Refused),
        "observability": _plain(optional_value(settings, "observability")),
        "extras": {key: _plain(optional_value(settings, key)) for key in EXTRAS_DEFAULT},
        "bindings": [raw_binding for _, raw_binding in parsed_bindings],
        "subdomain": {
            "enabled": require_bool(edge, "enabled", label="script subdomain", error=Refused),
            "previews_enabled": require_bool(edge, "previews_enabled", label="script subdomain", error=Refused),
        },
        "domains": domains,
        "deployment_id": require_str(serving, "id", label="serving deployment", non_empty=True, error=Refused),
        "version_id": require_str(serving_version, "version_id", label="serving version", non_empty=True, error=Refused),
        "endpoint": f"https://{NAME}.{hostname}.workers.dev",
    }


def shape(bindings: object) -> dict[str, dict[str, str | None]]:
    result: dict[str, dict[str, str | None]] = {}
    for raw_binding in expect_list(bindings, label="bindings", error=Refused):
        binding = expect_object(raw_binding, label="binding", error=Refused)
        kind = require_str(binding, "type", label="binding", non_empty=True, error=Refused)
        name = require_str(binding, "name", label="binding", non_empty=True, error=Refused)
        entry: dict[str, str | None] = {"type": kind}
        if kind == "plain_text":
            entry["text"] = require_str(binding, "text", label="binding", error=Refused)
        if kind == "send_email":
            entry["destination_address"] = optional_str(binding, "destination_address", label="binding", error=Refused)
        result[name] = entry
    return result


def check_live(state: object) -> None:
    obj = expect_object(state, label="relay state", error=Refused)
    names = shape(require_field(obj, "bindings", label="relay state", error=Refused))
    require(set(names) == {"BUILD_SHA", "EMAIL", *SECRETS}, "The live relay bindings are not the expected four")
    require(
        names["BUILD_SHA"]["type"] == "plain_text"
        and names["EMAIL"]["type"] == "send_email"
        and all(names[secret]["type"] == "secret_text" for secret in SECRETS),
        "A live relay binding has an unexpected type",
    )
    require(
        dump_json(optional_value(obj, "observability"), sort_keys=True) == dump_json(OBSERVABILITY, sort_keys=True),
        "The live relay telemetry is not the reviewed full-rate setting",
    )
    extras = require_object(obj, "extras", label="relay state", error=Refused)
    require(
        all(
            dump_json(optional_value(extras, key), sort_keys=True)
            in {dump_json(item, sort_keys=True) for item in allowed}
            for key, allowed in EXTRAS_DEFAULT.items()
        ),
        "The live relay has a placement, tail consumer, log push or limit that a redeploy would reset",
    )
    require(
        dump_json(optional_value(obj, "subdomain"), sort_keys=True)
        == dump_json({"enabled": True, "previews_enabled": False}, sort_keys=True)
        and optional_value(obj, "domains") == [],
        "The live relay exposure is not workers.dev only",
    )
    require(
        re.fullmatch(r"[^\s@,<>]+@[^\s@,<>]+\.[^\s@,<>]+", names["EMAIL"]["destination_address"] or ""),
        "The live relay mail destination is missing",
    )


def render(state: object, sha: str, main: str) -> RenderedConfig:
    require(SHA.fullmatch(sha), "The release SHA is not a full commit")
    check_live(state)
    obj = expect_object(state, label="relay state", error=Refused)
    names = shape(require_field(obj, "bindings", label="relay state", error=Refused))
    return {
        "name": NAME,
        "main": main,
        "compatibility_date": require_str(obj, "compatibility_date", label="relay state", non_empty=True, error=Refused),
        "compatibility_flags": optional_list(obj, "compatibility_flags", label="relay state", error=Refused),
        "workers_dev": True,
        "preview_urls": False,
        "observability": _plain(optional_value(obj, "observability")),
        "vars": {"BUILD_SHA": sha},
        "send_email": [{"name": "EMAIL", "destination_address": names["EMAIL"]["destination_address"]}],
    }


def expected_after(state: object, config: object) -> dict[str, dict[str, str | None]]:
    state_obj = expect_object(state, label="relay state", error=Refused)
    config_obj = expect_object(config, label="config", error=Refused)
    names = shape(require_field(state_obj, "bindings", label="relay state", error=Refused))
    vars_obj = require_object(config_obj, "vars", label="config", error=Refused)
    names["BUILD_SHA"] = {
        "type": "plain_text",
        "text": require_str(vars_obj, "BUILD_SHA", label="config.vars", error=Refused),
    }
    return names


def plan(state: object, config: object) -> list[str]:
    check_live(state)
    state_obj = expect_object(state, label="relay state", error=Refused)
    config_obj = expect_object(config, label="config", error=Refused)
    live = shape(require_field(state_obj, "bindings", label="relay state", error=Refused))
    after = expected_after(state_obj, config_obj)
    config_vars = require_object(config_obj, "vars", label="config", error=Refused)
    expected_send_email: list[dict[str, str | None]] = [
        {"name": "EMAIL", "destination_address": live["EMAIL"]["destination_address"]}
    ]
    require(
        optional_value(config_obj, "name") == NAME
        and optional_value(config_obj, "compatibility_date") == optional_value(state_obj, "compatibility_date")
        and optional_value(config_obj, "compatibility_flags") == optional_value(state_obj, "compatibility_flags")
        and dump_json(optional_value(config_obj, "observability"), sort_keys=True)
        == dump_json(optional_value(state_obj, "observability"), sort_keys=True)
        and optional_value(config_obj, "workers_dev") is True
        and optional_value(config_obj, "preview_urls") is False
        and not has_field(config_obj, "routes")
        and not has_field(config_obj, "route")
        and dump_json(optional_value(config_obj, "send_email"), sort_keys=True)
        == dump_json(expected_send_email, sort_keys=True)
        and set(object_keys(config_vars)) == {"BUILD_SHA"},
        "The rendered config differs from the live relay",
    )
    lines: list[str] = []
    for name in sorted(after):
        if live[name] == after[name]:
            lines.append(f"= {name}: unchanged ({live[name]['type']})")
        else:
            require(name == "BUILD_SHA", f"{name} would change")
            lines.append(f"~ BUILD_SHA: {live[name]['text']} -> {after[name]['text']}")
    lines += [
        "= telemetry: unchanged",
        "= compatibility date and flags: unchanged",
        "= hostname: workers.dev on, previews off, no custom domain: unchanged",
    ]
    return lines


def check_after(state: object, now: object, sha: str) -> None:
    check_live(now)
    state_obj = expect_object(state, label="relay state", error=Refused)
    now_obj = expect_object(now, label="deployed relay state", error=Refused)
    require(
        shape(require_field(now_obj, "bindings", label="deployed relay state", error=Refused))
        == expected_after(state_obj, {"vars": {"BUILD_SHA": sha}}),
        "The deployed relay bindings differ from the plan",
    )
    for key in KEPT:
        require(
            require_field(now_obj, key, label="deployed relay state", error=Refused)
            == require_field(state_obj, key, label="relay state", error=Refused),
            f"The deployed relay {key} changed",
        )
    require(
        require_str(now_obj, "version_id", label="deployed relay state", error=Refused)
        != require_str(state_obj, "version_id", label="relay state", error=Refused)
        and require_str(now_obj, "deployment_id", label="deployed relay state", error=Refused)
        != require_str(state_obj, "deployment_id", label="relay state", error=Refused),
        "The relay did not publish a new version",
    )


Headers = Mapping[str, str] | Message


def fetch_http(
    url: str,
    method: str = "GET",
    headers: Mapping[str, str] | None = None,
    body: object = None,
) -> tuple[int, Headers, bytes]:
    request = urllib.request.Request(
        url,
        method=method,
        headers={"User-Agent": "nntune-release/1", **(headers or {})},
        data=None if body is None else json.dumps(body).encode(),
    )
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            return response.status, response.headers, response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.headers, error.read()


def _response_request_id(body: bytes | str) -> str | None:
    payload = _decode_json_object(body, label="relay error body")
    return optional_str(payload, "request_id", label="relay error body", error=Refused)


def check_responses(
    responses: tuple[
        tuple[int, Headers, bytes],
        tuple[int, Headers, bytes],
        tuple[int, Headers, bytes],
    ],
    sha: str,
    require_reference: bool,
) -> None:
    denied, healthy, refused = responses
    require(
        denied[0] == 401 and healthy[0] == 204 and refused[0] == 403,
        f"The relay answered {denied[0]}, {healthy[0]} and {refused[0]} instead of 401, 204 and 403",
    )
    require(
        healthy[1].get("x-build-sha") == sha and healthy[1].get("x-mail-binding") == "present",
        "The relay does not serve the expected build with its mail binding",
    )
    if require_reference:
        references = [response[1].get("x-request-id") for response in responses]
        require(
            all(reference is not None and REFERENCE.fullmatch(reference) for reference in references)
            and len(set(references)) == 3,
            "The relay responses lack distinct request references",
        )
        for response, reference in ((denied, references[0]), (refused, references[2])):
            require(_response_request_id(response[2]) == reference, "A relay error body lacks its reference")


def probe(
    endpoint: str,
    bearer: str,
    sha: str,
    require_reference: bool,
    fetch: Callable[..., tuple[int, Headers, bytes]] = fetch_http,
    sleep: Callable[[float], None] = time.sleep,
) -> list[str | None]:
    auth = {"Authorization": "Bearer " + bearer}
    last: Exception | None = None
    for attempt in range(8):
        try:
            responses = (
                fetch(endpoint + "/healthz"),
                fetch(endpoint + "/healthz", headers=auth),
                fetch(endpoint + "/send", "POST", {**auth, "Content-Type": "application/json"}, SEND_PAYLOAD),
            )
            check_responses(responses, sha, require_reference)
            return [response[1].get("x-request-id") for response in responses]
        except (Refused, OSError, ValueError) as error:
            last = error
            if attempt < 7:
                sleep(4)
    raise Refused(str(last))


def bearer_works(
    endpoint: str,
    bearer: str,
    fetch: Callable[..., tuple[int, Headers, bytes]] = fetch_http,
) -> bool:
    require(BEARER.fullmatch(bearer or ""), "PRODUCTION_MAIL_RELAY_BEARER is empty or not 64 lowercase hex characters")
    status = fetch(endpoint + "/healthz", headers={"Authorization": "Bearer " + bearer})[0]
    require(status in (204, 401), f"The relay answered {status} to an authenticated health check")
    return status == 204


def probe_open(
    endpoint: str,
    require_reference: bool,
    fetch: Callable[..., tuple[int, Headers, bytes]] = fetch_http,
    sleep: Callable[[float], None] = time.sleep,
) -> str | None:
    last: Exception | None = None
    for attempt in range(8):
        try:
            references: list[str | None] = []
            for response in (
                fetch(endpoint + "/healthz"),
                fetch(endpoint + "/send", "POST", {"Content-Type": "application/json"}, SEND_PAYLOAD),
            ):
                status, headers, body = response
                require(status == 401, f"The relay answered {status} instead of 401")
                reference = headers.get("x-request-id")
                if require_reference:
                    require(
                        reference is not None
                        and REFERENCE.fullmatch(reference)
                        and _response_request_id(body) == reference,
                        "The relay 401 lacks a matching request reference",
                    )
                references.append(reference)
            require(not require_reference or references[0] != references[1], "The relay reused a request reference")
            return references[0]
        except (Refused, OSError, ValueError) as error:
            last = error
            if attempt < 7:
                sleep(4)
    raise Refused(str(last))


def rollback(
    state: object,
    fetch: Callable[..., object] = cloudflare,
    account: str | None = None,
    sleep: Callable[[float], None] = time.sleep,
) -> LiveRelayState:
    account = account or os.environ["CLOUDFLARE_ACCOUNT_ID"]
    state_obj = expect_object(state, label="rollback state", error=Refused)
    version_id = require_str(state_obj, "version_id", label="rollback state", non_empty=True, error=Refused)
    expected_bindings = shape(require_field(state_obj, "bindings", label="rollback state", error=Refused))
    require(VERSION.fullmatch(version_id), "The recorded relay version is invalid")
    for attempt in range(3):
        try:
            fetch(
                f"/accounts/{account}/workers/scripts/{NAME}/deployments",
                "POST",
                {"strategy": "percentage", "versions": [{"version_id": version_id, "percentage": 100}]},
            )
            break
        except Refused:
            if attempt == 2:
                raise
            sleep(3)
    for _ in range(5):
        restored = read_live(fetch, account)
        if restored["version_id"] == version_id:
            check_live(restored)
            require(shape(restored["bindings"]) == expected_bindings, "The restored relay bindings differ")
            return restored
        sleep(3)
    raise Refused("The previous relay version could not be confirmed")


def load(path: str) -> JsonObject:
    with open(path, encoding="utf-8") as handle:
        return _decode_json_object(handle.read(), label=f"JSON file {path}")


def dump(path: str, value: object) -> None:
    with open(path, "w", encoding="utf-8", opener=lambda p, f: os.open(p, f, 0o600)) as handle:
        handle.write(dump_json(value))


def main(argv: Sequence[str]) -> None:
    usage = (
        "production_mail_relay.py snapshot FILE | render FILE SHA MAIN OUT | plan FILE CONFIG | "
        "probe-before FILE | verify FILE SHA | rollback FILE"
    )
    if not argv:
        sys.exit(usage)
    command = argv[0]
    try:
        if command == "snapshot":
            state = read_live()
            check_live(state)
            destination = shape(state["bindings"])["EMAIL"]["destination_address"]
            print(f"::add-mask::{destination}")
            dump(argv[1], state)
            print(f"Live relay version {state['version_id']} serves build {shape(state['bindings'])['BUILD_SHA']['text']}")
        elif command == "render":
            dump(argv[4], render(load(argv[1]), argv[2], argv[3]))
        elif command == "plan":
            lines = plan(load(argv[1]), load(argv[2]))
            print("\n".join(lines))
            if os.environ.get("GITHUB_STEP_SUMMARY"):
                with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
                    summary.write("### Mail relay deploy plan\n\n```\n" + "\n".join(lines) + "\n```\n")
        elif command == "probe-before":
            state = load(argv[1])
            live_sha = shape(require_field(state, "bindings", label="relay state", error=Refused))["BUILD_SHA"]["text"]
            assert_sha = live_sha or ""
            endpoint = require_str(state, "endpoint", label="relay state", non_empty=True, error=Refused)
            bearerless = os.environ.get("MAIL_RELAY_BEARERLESS") == "true"
            bearer = os.environ.get("MAIL_RELAY_BEARER", "")
            if bearerless and not BEARER.fullmatch(bearer):
                works = False
            else:
                works = bearer_works(endpoint, bearer)
            if works:
                probe(endpoint, os.environ["MAIL_RELAY_BEARER"], assert_sha, False)
                print("The live relay answers 401, 204 and 403 as before the deploy")
            else:
                require(
                    bearerless,
                    "The relay refuses the repository bearer; dispatch with bearerless=true to accept the weaker proof",
                )
                probe_open(endpoint, False)
                updated = {key: optional_value(state, key) for key in object_keys(state)}
                updated["bearer_ok"] = False
                dump(argv[1], updated)
                print("::warning::BEARERLESS RUN: the 204 and 403 checks are skipped. Prove sign-in delivery from the relay logs.")
        elif command == "verify":
            state, sha = load(argv[1]), argv[2]
            prev_version = require_str(state, "version_id", label="relay state", non_empty=True, error=Refused)
            endpoint = require_str(state, "endpoint", label="relay state", non_empty=True, error=Refused)
            now = read_live()
            for _ in range(4):
                if now["version_id"] != prev_version:
                    break
                time.sleep(3)
                now = read_live()
            check_after(state, now, sha)
            if optional_bool(state, "bearer_ok", label="relay state", error=Refused) is False:
                reference = probe_open(endpoint, True)
                print(
                    f"Relay serves version {now['version_id']} for {sha}: 401 reference {reference}; bindings, secrets and "
                    "telemetry unchanged. The authenticated 204 and 403 checks were skipped (bearer not the relay's)."
                )
            else:
                references = probe(endpoint, os.environ["MAIL_RELAY_BEARER"], sha, True)
                print(
                    f"Relay serves {sha}: 401 reference {references[0]}, 204 reference {references[1]}, "
                    f"send guard reference {references[2]}; bindings, secrets and telemetry unchanged"
                )
        elif command == "rollback":
            restored = rollback(load(argv[1]))
            print(f"Restored relay version {restored['version_id']}")
        else:
            sys.exit(usage)
    except Refused as error:
        print(f"::error::Mail relay release refused: {error}")
        sys.exit(1)
    except OSError:
        print("::error::Mail relay release refused: the relay or Cloudflare could not be reached")
        sys.exit(1)
    except (KeyError, IndexError, ValueError):
        print("::error::Mail relay release refused: the input or the Cloudflare answer is malformed")
        sys.exit(1)


if __name__ == "__main__":
    main(sys.argv[1:])
