"""Release the production mail relay without changing anything but its code.

The relay sends the owner's sign-in link, so a redeploy must keep the live Worker exactly
as it is: the same bindings, the same secrets, the same telemetry and the same hostname.
`snapshot` records what the live Worker holds, `render` builds the config from that record
(not from the repository), `plan` prints the difference and refuses any change except the
build, `probe` and `verify` prove the new build, and `rollback` puts the previous version back.

The deploy never uploads a secret, so the bearer and the recipient stay what they are.
"""

import json
import os
import re
import sys
import time
import urllib.error
import urllib.request

NAME = "nntune-mail-relay"
API = "https://api.cloudflare.com/client/v4"
SHA = re.compile(r"[0-9a-f]{40}")
REFERENCE = re.compile(r"[0-9a-f]{16}")
BEARER = re.compile(r"[0-9a-f]{64}")
VERSION = re.compile(r"[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}")
SECRETS = ("MAIL_RELAY_BEARER", "MAIL_RELAY_RECIPIENT")
# Settings a deploy would reset if they were set live and left out of the config: refuse rather than lose them.
EXTRAS_DEFAULT = {"placement": ({}, None), "tail_consumers": ([], None), "logpush": (False, None), "limits": ({}, None)}
KEPT = ("compatibility_date", "compatibility_flags", "observability", "extras", "subdomain", "domains")
OBSERVABILITY = {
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


def require(condition, message):
    if not condition:
        raise Refused(message)


def cloudflare(path, method="GET", body=None):
    request = urllib.request.Request(
        API + path, method=method, data=None if body is None else json.dumps(body).encode(),
        headers={"Authorization": "Bearer " + os.environ["CLOUDFLARE_API_TOKEN"],
                 "Content-Type": "application/json", "User-Agent": "nntune-release/1"})
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            document = json.load(response)
    except urllib.error.HTTPError as error:
        raise Refused(f"Cloudflare refused {method} {path} with HTTP {error.code}") from None
    require(document.get("success") is True, f"Cloudflare did not accept {method} {path}")
    return document


def read_live(fetch=cloudflare, account=None):
    """The state a redeploy has to preserve, read from the serving Worker."""
    account = account or os.environ["CLOUDFLARE_ACCOUNT_ID"]
    script = f"/accounts/{account}/workers/scripts/{NAME}"
    settings = fetch(script + "/settings")["result"]
    deployments = fetch(script + "/deployments")["result"]["deployments"]
    require(deployments, "The relay has no deployment")
    serving = deployments[0]
    require(len(serving["versions"]) == 1 and serving["versions"][0]["percentage"] == 100,
            "The relay is not on one version at 100%")
    edge = fetch(script + "/subdomain")["result"]
    domains = fetch(f"/accounts/{account}/workers/domains?service={NAME}")["result"]
    hostname = fetch(f"/accounts/{account}/workers/subdomain")["result"]["subdomain"]
    require(re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", hostname or ""), "The Workers subdomain is missing")
    return {
        "compatibility_date": settings["compatibility_date"],
        "compatibility_flags": settings.get("compatibility_flags") or [],
        "observability": settings.get("observability"),
        "extras": {key: settings.get(key) for key in EXTRAS_DEFAULT},
        "bindings": sorted(settings["bindings"], key=lambda binding: binding["name"]),
        "subdomain": {"enabled": edge["enabled"], "previews_enabled": edge["previews_enabled"]},
        "domains": sorted(row.get("hostname", "") for row in domains),
        "deployment_id": serving["id"],
        "version_id": serving["versions"][0]["version_id"],
        "endpoint": f"https://{NAME}.{hostname}.workers.dev",
    }


def shape(bindings):
    """Binding names and types, with the plain and mail values that must not move."""
    result = {}
    for binding in bindings:
        entry = {"type": binding["type"]}
        if binding["type"] == "plain_text":
            entry["text"] = binding["text"]
        if binding["type"] == "send_email":
            entry["destination_address"] = binding.get("destination_address")
        result[binding["name"]] = entry
    return result


def check_live(state):
    names = shape(state["bindings"])
    require(set(names) == {"BUILD_SHA", "EMAIL", *SECRETS}, "The live relay bindings are not the expected four")
    require(names["BUILD_SHA"]["type"] == "plain_text" and names["EMAIL"]["type"] == "send_email" and
            all(names[secret]["type"] == "secret_text" for secret in SECRETS),
            "A live relay binding has an unexpected type")
    require(state["observability"] == OBSERVABILITY, "The live relay telemetry is not the reviewed full-rate setting")
    require(all(state["extras"][key] in allowed for key, allowed in EXTRAS_DEFAULT.items()),
            "The live relay has a placement, tail consumer, log push or limit that a redeploy would reset")
    require(state["subdomain"] == {"enabled": True, "previews_enabled": False} and state["domains"] == [],
            "The live relay exposure is not workers.dev only")
    require(re.fullmatch(r"[^\s@,<>]+@[^\s@,<>]+\.[^\s@,<>]+", names["EMAIL"]["destination_address"] or ""),
            "The live relay mail destination is missing")


def render(state, sha, main):
    """The wrangler config, built from the live Worker so only the build can differ."""
    require(SHA.fullmatch(sha), "The release SHA is not a full commit")
    check_live(state)
    names = shape(state["bindings"])
    return {
        "name": NAME,
        "main": main,
        "compatibility_date": state["compatibility_date"],
        "compatibility_flags": state["compatibility_flags"],
        "workers_dev": True,
        "preview_urls": False,
        "observability": state["observability"],
        "vars": {"BUILD_SHA": sha},
        "send_email": [{"name": "EMAIL", "destination_address": names["EMAIL"]["destination_address"]}],
    }


def expected_after(state, config):
    """What the live bindings must be after the deploy: the live four with the build replaced."""
    names = shape(state["bindings"])
    names["BUILD_SHA"] = {"type": "plain_text", "text": config["vars"]["BUILD_SHA"]}
    return names


def plan(state, config):
    """Lines for the summary, and a refusal when the config would change more than the build."""
    check_live(state)
    live = shape(state["bindings"])
    after = expected_after(state, config)
    require(config["name"] == NAME and config["compatibility_date"] == state["compatibility_date"] and
            config["compatibility_flags"] == state["compatibility_flags"] and
            config["observability"] == state["observability"] and config["workers_dev"] is True and
            config["preview_urls"] is False and "routes" not in config and "route" not in config and
            config["send_email"] == [{"name": "EMAIL", "destination_address": live["EMAIL"]["destination_address"]}] and
            set(config["vars"]) == {"BUILD_SHA"}, "The rendered config differs from the live relay")
    lines = []
    for name in sorted(after):
        if live[name] == after[name]:
            lines.append(f"= {name}: unchanged ({live[name]['type']})")
        else:
            require(name == "BUILD_SHA", f"{name} would change")
            lines.append(f"~ BUILD_SHA: {live[name]['text']} -> {after[name]['text']}")
    lines += ["= telemetry: unchanged", "= compatibility date and flags: unchanged",
              "= hostname: workers.dev on, previews off, no custom domain: unchanged"]
    return lines


def check_after(state, now, sha):
    """The deployed Worker holds everything it held, serves the new build and is a new version."""
    check_live(now)
    require(shape(now["bindings"]) == expected_after(state, {"vars": {"BUILD_SHA": sha}}),
            "The deployed relay bindings differ from the plan")
    for key in KEPT:
        require(now[key] == state[key], f"The deployed relay {key} changed")
    require(now["version_id"] != state["version_id"] and now["deployment_id"] != state["deployment_id"],
            "The relay did not publish a new version")


def fetch_http(url, method="GET", headers=None, body=None):
    request = urllib.request.Request(url, method=method, headers={"User-Agent": "nntune-release/1", **(headers or {})},
                                     data=None if body is None else json.dumps(body).encode())
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            return response.status, response.headers, response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.headers, error.read()


def check_responses(responses, sha, require_reference):
    """The endpoint answers like the owner's relay: auth, build, mail binding, guarded send."""
    denied, healthy, refused = responses
    require(denied[0] == 401 and healthy[0] == 204 and refused[0] == 403,
            f"The relay answered {denied[0]}, {healthy[0]} and {refused[0]} instead of 401, 204 and 403")
    require(healthy[1].get("x-build-sha") == sha and healthy[1].get("x-mail-binding") == "present",
            "The relay does not serve the expected build with its mail binding")
    if require_reference:
        references = [response[1].get("x-request-id") for response in responses]
        require(all(reference and REFERENCE.fullmatch(reference) for reference in references) and
                len(set(references)) == 3, "The relay responses lack distinct request references")
        for response, reference in ((denied, references[0]), (refused, references[2])):
            require(json.loads(response[2]).get("request_id") == reference, "A relay error body lacks its reference")


def probe(endpoint, bearer, sha, require_reference, fetch=fetch_http, sleep=time.sleep):
    """Retry while the new version propagates. The send request names a stranger, so no mail leaves."""
    auth = {"Authorization": "Bearer " + bearer}
    last = None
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


def bearer_works(endpoint, bearer, fetch=fetch_http):
    """True when the relay accepts the bearer, False when it refuses a well-formed one. A bearer that is
    empty or malformed, or a relay that is neither 204 nor 401, is a refusal of the whole lane."""
    require(BEARER.fullmatch(bearer or ""), "PRODUCTION_MAIL_RELAY_BEARER is empty or not 64 lowercase hex characters")
    status = fetch(endpoint + "/healthz", headers={"Authorization": "Bearer " + bearer})[0]
    require(status in (204, 401), f"The relay answered {status} to an authenticated health check")
    return status == 204


def probe_open(endpoint, require_reference, fetch=fetch_http, sleep=time.sleep):
    """The checks that need no bearer: a refused health check and a refused send each carry a reference
    that their body repeats. The send is unauthenticated, so no mail leaves."""
    last = None
    for attempt in range(8):
        try:
            references = []
            for response in (fetch(endpoint + "/healthz"),
                             fetch(endpoint + "/send", "POST", {"Content-Type": "application/json"}, SEND_PAYLOAD)):
                status, headers, body = response
                require(status == 401, f"The relay answered {status} instead of 401")
                reference = headers.get("x-request-id")
                if require_reference:
                    require(reference and REFERENCE.fullmatch(reference) and json.loads(body).get("request_id") == reference,
                            "The relay 401 lacks a matching request reference")
                references.append(reference)
            require(not require_reference or references[0] != references[1], "The relay reused a request reference")
            return references[0]
        except (Refused, OSError, ValueError) as error:
            last = error
            if attempt < 7:
                sleep(4)
    raise Refused(str(last))


def rollback(state, fetch=cloudflare, account=None, sleep=time.sleep):
    """Put the version that was serving before the deploy back at 100%."""
    account = account or os.environ["CLOUDFLARE_ACCOUNT_ID"]
    require(VERSION.fullmatch(state["version_id"]), "The recorded relay version is invalid")
    for attempt in range(3):
        try:
            fetch(f"/accounts/{account}/workers/scripts/{NAME}/deployments", "POST",
                  {"strategy": "percentage", "versions": [{"version_id": state["version_id"], "percentage": 100}]})
            break
        except Refused:
            if attempt == 2:
                raise
            sleep(3)
    for _ in range(5):
        restored = read_live(fetch, account)
        if restored["version_id"] == state["version_id"]:
            check_live(restored)
            require(shape(restored["bindings"]) == shape(state["bindings"]), "The restored relay bindings differ")
            return restored
        sleep(3)
    raise Refused("The previous relay version could not be confirmed")


def load(path):
    with open(path, encoding="utf-8") as handle:
        return json.load(handle)


def dump(path, value):
    with open(path, "w", encoding="utf-8", opener=lambda p, f: os.open(p, f, 0o600)) as handle:
        json.dump(value, handle)


def main(argv):
    usage = ("production_mail_relay.py snapshot FILE | render FILE SHA MAIN OUT | plan FILE CONFIG | "
             "probe-before FILE | verify FILE SHA | rollback FILE")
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
            live_sha = shape(state["bindings"])["BUILD_SHA"]["text"]
            bearerless = os.environ.get("MAIL_RELAY_BEARERLESS") == "true"
            bearer = os.environ.get("MAIL_RELAY_BEARER", "")
            if bearerless and not BEARER.fullmatch(bearer):
                works = False
            else:
                works = bearer_works(state["endpoint"], bearer)
            if works:
                probe(state["endpoint"], os.environ["MAIL_RELAY_BEARER"], live_sha, False)
                print("The live relay answers 401, 204 and 403 as before the deploy")
            else:
                # Only a deliberate dispatch input gets here. The 204 and 403 checks are the lane's only automatic
                # signal that sign-in delivery broke, so a push never runs without them.
                require(bearerless, "The relay refuses the repository bearer; dispatch with bearerless=true to accept the weaker proof")
                probe_open(state["endpoint"], False)
                dump(argv[1], {**state, "bearer_ok": False})
                print("::warning::BEARERLESS RUN: the 204 and 403 checks are skipped. Prove sign-in delivery from the relay logs.")
        elif command == "verify":
            state, sha = load(argv[1]), argv[2]
            for _ in range(5):
                now = read_live()
                if now["version_id"] != state["version_id"]:
                    break
                time.sleep(3)
            check_after(state, now, sha)
            if state.get("bearer_ok") is False:
                reference = probe_open(state["endpoint"], True)
                print(f"Relay serves version {now['version_id']} for {sha}: 401 reference {reference}; bindings, secrets and "
                      "telemetry unchanged. The authenticated 204 and 403 checks were skipped (bearer not the relay's).")
            else:
                references = probe(state["endpoint"], os.environ["MAIL_RELAY_BEARER"], sha, True)
                print(f"Relay serves {sha}: 401 reference {references[0]}, 204 reference {references[1]}, "
                      f"send guard reference {references[2]}; bindings, secrets and telemetry unchanged")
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
