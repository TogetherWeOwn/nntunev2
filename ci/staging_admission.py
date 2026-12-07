#!/usr/bin/env python3
"""Attempt-bound staging receipts. No approval enrollment or operational PASS.

The production CLI reads only reviewed policy from its main workflow checkout,
Git objects and authenticated Actions metadata. Offline fixtures call the pure
functions; there is deliberately no production policy/API/local-receipt override.
The offline terminal-push diagnostic cannot produce a receipt or verified pins.
"""

import argparse
import hashlib
import io
import json
import math
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET
import zipfile
import zlib
from datetime import datetime, timedelta, timezone

ROOT = Path(__file__).resolve().parent.parent
POLICY = "ci/staging-admission-policy.json"
CONTRACT = "ci/product-journey-contract.json"
WORKFLOW = ".github/workflows/deploy.yml"
COMPARISON_WORKFLOW = ".github/workflows/private-staging-comparison.yml"
JOURNEY = "post-deploy-e2e / full journey (signup → library → meter → limits)"
PRIVATE = "private-music"
PRIVATE_JOURNEY = "post-deploy private music journey"
RESTORE_STEP = "Confirm disarmed private staging restoration"
RESTORE_JOB = "staging-restoration-evidence"
PRIVATE_CRITERIA = frozenset({"upload-to-library", "play", "seek", "queue", "anonymous-refused",
                              "unlisted-refused", "revoked-or-expired-refused", "video-off"})
PRIVATE_TRACK_FILE = "fixtures/synthetic-flac/private-staging/tone-a.flac"
PRIVATE_CUTOFF_PROOF = "private-cutoff-refusal"
PRIVATE_TRACK_PROOFS = {
    "private-publication": "upload-to-library",
    "private-library": "upload-to-library",
    "private-play": "play",
    "private-anonymous-refusal": "anonymous-refused",
    "private-unlisted-refusal": "unlisted-refused",
    PRIVATE_CUTOFF_PROOF: "revoked-or-expired-refused",
}
IDENTITY_PHASES = ("build-identity", "build-identity-final")
# The ordinary Playwright JUnit reporter uses the spec filename and test title.
ORDINARY_IDENTITY_CASES = {
    "build-identity": (
        "build-identity.spec.ts",
        "deployed build matches the promotion SHA (exact-head staging evidence)",
    ),
    "build-identity-final": (
        "zz-build-identity-final.spec.ts",
        "deployed build still matches the promotion SHA at journey end (superseded-deploy guard)",
    ),
}
RECORD = "Record candidate admission receipt"
UPLOAD = "Upload candidate admission receipt"
# Bind conservative dependency roots, not a hand-picked set of test helpers.
# The journey loads every e2e spec, imports helpers and reads/spawns root inputs.
# Tree object IDs include all committed descendants, names, types and modes;
# package/lock/config changes and new/deleted dependencies cannot be missed.
# Changes outside these roots still do not expire evidence just by moving main.
TRUSTED_TREES = (
    "e2e", ".github", "fixtures/cc0", "config", "workers", "crates/nntune-config",
)
TRUSTED_FILES = (
    "ci/staging_admission.py", POLICY, CONTRACT, "bin/smoke.mjs", "Cargo.toml", "README.md",
    "apps/web/wrangler.toml", "crates/nntune-core/src/transcode.rs",
    "containers/mb-import/Dockerfile", "docs/api-errors.md", "docs/cost-basis.md",
)
SHA = re.compile(r"[0-9a-f]{40}")
HASH = re.compile(r"[0-9a-f]{64}")
UUID = re.compile(r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}")
LABEL = re.compile(r"[A-Za-z0-9_.:/@ -]{1,200}")
EVIDENCE_TIME = re.compile(
    r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]{1,6})?"
    r"(?:Z|[+-](?:[01][0-9]|2[0-3]):[0-5][0-9])"
)
MAX_JSON = 256 * 1024
MAX_ARCHIVE = 512 * 1024
MAX_XML = 2 * 1024 * 1024
MAX_RUN_PAGE = 4 * 1024 * 1024
MAX_JOB_PAGE = 4 * 1024 * 1024
PENDING_RUN_STATES = ("queued", "in_progress", "waiting", "pending", "requested")
TERMINAL_CONCLUSIONS = ("success", "failure", "cancelled", "skipped", "timed_out",
                        "action_required", "neutral", "stale", "startup_failure")
JOURNEY_GATES = ("Run full journey", "Enforce journey evidence gate (all-skipped must fail)")
CWV_STEP = "Enforce staging cold-load CWV"
RELEASE_ADMISSION = "Admit held staging release"
RELEASE_PRODUCER_FILES = (WORKFLOW, ".github/workflows/e2e-staging.yml", "ci/staging_admission.py", POLICY)
DEPLOY_STEPS = {"staging-web": "Deploy to staging", "staging-api": "Deploy api to staging"}
PRIVATE_DEPLOY_STEPS = {**DEPLOY_STEPS, "staging-stream": "Deploy stream to staging"}


class Refused(Exception):
    pass


class RunSearchCeiling(Refused):
    pass


class PrivateJobRefused(Refused):
    def __init__(self, job_name, run_id, attempt, pending):
        super().__init__("required job did not pass in selected attempt")
        target = f"{job_name} in staging run {run_id}, attempt {attempt}"
        if pending:
            self.action = f"{target} is pending. Wait for the attempt to finish, then recheck the evidence."
        else:
            self.action = f"{target} did not succeed. Inspect the job and return to candidate qualification."


def require(condition, reason):
    if not condition:
        raise Refused(reason)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def decimal(value):
    require(type(value) in (int, str) and re.fullmatch(r"[1-9][0-9]{0,15}", str(value)),
            "invalid run, attempt or repository identity")
    return str(value)


def timestamp(value):
    require(isinstance(value, str) and EVIDENCE_TIME.fullmatch(value), "missing or invalid evidence time")
    try:
        return datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError:
        raise Refused("invalid evidence time") from None


def parse_json(data, limit=MAX_JSON):
    require(len(data) <= limit, "oversized JSON")

    def unique(pairs):
        result = {}
        for key, value in pairs:
            require(key not in result, "duplicate JSON field")
            result[key] = value
        return result

    def finite(token):
        value = float(token)
        require(math.isfinite(value), "malformed JSON")
        return value

    try:
        result = json.loads(data, object_pairs_hook=unique, parse_constant=finite, parse_float=finite)
        require(isinstance(result, dict), "invalid JSON object")
        return result
    except (ValueError, RecursionError):
        raise Refused("malformed JSON") from None


def approved_contract(policy, contract_bytes):
    require(isinstance(policy, dict) and type(policy.get("schema")) is int
            and policy["schema"] == 1 and policy.get("evaluator") == "junit-map-v1",
            "unsupported trusted policy")
    approvals = policy.get("approvals")
    require(isinstance(approvals, list) and len(approvals) == 1,
            "approved product contract unavailable or ambiguous")
    approval = approvals[0]
    require(isinstance(approval, dict) and approval.get("sha256") == digest(contract_bytes),
            "unapproved product contract hash")
    for key in ("spec_revision", "product_approval", "qa_approval"):
        require(isinstance(approval.get(key), str) and LABEL.fullmatch(approval[key]),
                "missing authenticated approval/spec reference in trusted policy")
    contract = parse_json(contract_bytes)
    require(type(contract.get("schema")) is int and contract["schema"] == 1
            and contract.get("evaluator") == policy["evaluator"]
            and contract.get("spec_revision") == approval["spec_revision"], "contract policy mismatch")
    require("journey" not in contract or contract["journey"] == PRIVATE, "unsupported contract journey")
    criteria = contract.get("criteria")
    require(isinstance(criteria, list) and 0 < len(criteria) <= 200, "empty or invalid applicability")
    seen = set()
    selectors = set()
    applicable = set()
    for criterion in criteria:
        require(isinstance(criterion, dict), "invalid criterion record")
        key = criterion.get("id")
        require(isinstance(key, str) and LABEL.fullmatch(key) and key not in seen,
                "invalid or duplicate criterion")
        seen.add(key)
        require(type(criterion.get("applicable")) is bool, "unknown applicability")
        if not criterion["applicable"]:
            require(isinstance(criterion.get("rationale"), str) and criterion["rationale"].strip(),
                    "exclusion lacks approved rationale")
            continue
        applicable.add(key)
        evidence = criterion.get("evidence")
        require(isinstance(evidence, list) and 0 < len(evidence) <= 100,
                "applicable criterion has no executable evidence")
        for item in evidence:
            require(isinstance(item, dict) and item.keys() == {"classname", "name", "outcome"}
                    and item["outcome"] == "passed"
                    and all(isinstance(item[k], str) and 0 < len(item[k]) <= 500
                            for k in ("classname", "name")), "unsupported evidence mapping")
            selector = (item["classname"], item["name"])
            require(selector not in selectors, "ambiguous evidence mapping")
            selectors.add(selector)
        if contract.get("journey") == PRIVATE and key in PRIVATE_CRITERIA:
            require(any((e["classname"], e["name"]) == (PRIVATE, key) for e in evidence),
                    "private criterion lacks its required case mapping")
    require(applicable, "no applicable product criteria")
    if contract.get("journey") == PRIVATE:
        require(PRIVATE_CRITERIA <= applicable, "private release criteria missing or excluded")
    return contract


def private_deployments(pins, sha, provenance=None):
    """Validate fixed deployment pins and return the provider identity portion."""
    require(isinstance(pins, dict) and pins.keys() == PRIVATE_DEPLOY_STEPS.keys(),
            "missing or unexpected private deployment lane")
    fields = {"worker", "build_sha", "version_id", "deployment_id"}
    provenance = provenance or {}
    for lane, pin in pins.items():
        worker = f"nntune-{lane.removeprefix('staging-')}-staging"
        require(isinstance(pin, dict) and pin.keys() == fields | provenance.keys()
                and pin["worker"] == worker and pin["build_sha"] == sha
                and all(isinstance(pin[key], str) and UUID.fullmatch(pin[key])
                        for key in ("version_id", "deployment_id")), "invalid private deployment identity")
        require(all(pin[key] == value for key, value in provenance.items()),
                "private deployment run or attempt mismatch")
    return {lane: {key: pin[key] for key in fields} for lane, pin in pins.items()}


def junit_evidence(xml, contract):
    require(0 < len(xml) <= MAX_XML and b"<!DOCTYPE" not in xml and b"<!ENTITY" not in xml,
            "missing or unsafe JUnit evidence")
    try:
        root = ET.fromstring(xml)
    except ET.ParseError:
        raise Refused("malformed JUnit evidence") from None
    cases = list(root.iter("testcase"))
    require(0 < len(cases) <= 10000, "empty or oversized journey")
    rows = {}
    identities = {}
    track_proofs = []
    private = contract.get("journey") == PRIVATE
    for case in cases:
        selector = (case.get("classname"), case.get("name"))
        expected_failure = any(p.get("name") == "fail" for p in case.findall("properties/property"))
        failure = any(c.tag in ("failure", "error", "flakyFailure", "flakyError", "rerunFailure", "rerunError")
                      for c in case)
        outcome = "skipped" if case.find("skipped") is not None else (
            "failed" if failure or expected_failure or (private and case.get("retry") != "0") else "passed")
        rows.setdefault(selector, []).append(outcome)
        for prop in case.findall("properties/property"):
            name = prop.get("name")
            if private and name in PRIVATE_TRACK_PROOFS and outcome == "passed":
                track_proofs.append((selector, name, prop.get("value", "")))
            if name == "candidate-identity":
                require(outcome == "passed", "identity test did not pass")
                value = parse_json(prop.get("value", "").encode())
                phase = value.get("phase")
                require(phase in IDENTITY_PHASES and phase not in identities,
                        "missing or ambiguous live identities")
                require(all(isinstance(value.get(k), str) and SHA.fullmatch(value[k])
                            for k in ("web", "api", "expected")), "malformed live identities")
                timestamp(value.get("observed_at"))
                identities[phase] = {k: value[k] for k in
                                     ("phase", "web", "api", "expected", "observed_at")}
                if private:
                    require(selector == (PRIVATE, phase), "unexpected private identity case")
                    identities[phase]["deployments"] = private_deployments(value.get("deployments"), value["expected"])
                else:
                    require(selector == ORDINARY_IDENTITY_CASES[phase], "unexpected ordinary identity case")
    if private:
        require(all(rows.get((PRIVATE, phase)) == ["passed"] for phase in IDENTITY_PHASES),
                "private identity cases did not pass exactly once")
    coverage = []
    for criterion in contract["criteria"]:
        if not criterion["applicable"]:
            continue
        outcomes = [rows.get((e["classname"], e["name"]), []) for e in criterion["evidence"]]
        coverage.append({"id": criterion["id"], "outcome": "passed" if
                         all(value == ["passed"] for value in outcomes) else "incomplete"})
    return coverage, identities, track_proofs


def private_cutoff_track(value):
    cutoff = value.get("cutoff_listener")
    require(isinstance(cutoff, str) and UUID.fullmatch(cutoff) and cutoff == value.get("refused_listener"),
            "private cutoff refusal does not identify the invited listener")
    return {key: item for key, item in value.items() if key not in ("cutoff_listener", "refused_listener")}


def private_track_evidence(track_proofs):
    observations = {}
    for selector, name, value in track_proofs:
        require(selector == (PRIVATE, PRIVATE_TRACK_PROOFS[name]) and name not in observations,
                "misplaced or duplicate private track evidence")
        proof = parse_json(value.encode())
        observations[name] = private_cutoff_track(proof) if name == PRIVATE_CUTOFF_PROOF else proof
    require(observations.keys() == PRIVATE_TRACK_PROOFS.keys(), "missing private track evidence")
    publication = observations["private-publication"]
    require(all(proof == publication for proof in observations.values()),
            "private journey observed different tracks, builds or attempts")
    return publication


def validate_receipt(receipt, *, repo, sha, run_id, attempt, workflow_sha,
                     manifest_hash, policy, contract_bytes, private_track_sha256=None):
    contract = approved_contract(policy, contract_bytes)
    require(isinstance(receipt, dict) and type(receipt.get("schema")) is int and receipt["schema"] == 1
            and receipt.get("repository") == repo
            and receipt.get("environment") == "staging" and receipt.get("workflow") == WORKFLOW
            and receipt.get("event") == "push" and receipt.get("ref") == "refs/heads/main"
            and receipt.get("sha") == sha and receipt.get("workflow_sha") == workflow_sha
            and receipt.get("run_id") == run_id and receipt.get("run_attempt") == attempt,
            "receipt source, producer or attempt mismatch")
    require(isinstance(manifest_hash, str) and HASH.fullmatch(manifest_hash)
            and receipt.get("migration_manifest_sha256") == manifest_hash,
            "candidate migration manifest mismatch")
    require(receipt.get("contract_sha256") == digest(contract_bytes)
            and receipt.get("policy_sha256") == digest(json.dumps(policy, sort_keys=True).encode())
            and receipt.get("evaluator") == policy["evaluator"], "receipt approval/evaluator mismatch")
    require(receipt.get("journey") == contract.get("journey"), "receipt journey mismatch")
    api = receipt.get("api")
    require(isinstance(api, dict) and api.get("deployed") is True
            and api == {"job": "staging-api", "deployed": True, "outcome": "deployed", "source_sha": sha},
            "candidate API not actually deployed from the same source")
    private = contract.get("journey") == PRIVATE
    if private:
        pins = private_deployments(receipt.get("deployments"), sha, {"run_id": run_id, "run_attempt": attempt})
    else:
        require(receipt.get("legacy_gate") == "success", "legacy journey gate did not pass")
    expected = [{"id": c["id"], "outcome": "passed"} for c in contract["criteria"] if c["applicable"]]
    require(receipt.get("coverage") == expected, "applicable product evidence incomplete, skipped or failed")
    if private:
        track = receipt.get("private_track")
        expected_track = {"run_id": run_id, "run_attempt": attempt, "build_sha": sha,
                          "sha256": private_track_sha256}
        require(isinstance(track, dict) and track.keys() == expected_track.keys() | {"track_id"}
                and isinstance(track["track_id"], str) and UUID.fullmatch(track["track_id"])
                and isinstance(track["sha256"], str) and HASH.fullmatch(track["sha256"])
                and all(track[k] == v for k, v in expected_track.items()),
                "private track evidence does not match the selected run, build or synthetic audio")
    require(receipt.get("result") == "satisfied" and receipt.get("reasons") == [],
            "receipt is nonqualifying")
    require(isinstance(receipt.get("junit_sha256"), str) and HASH.fullmatch(receipt["junit_sha256"]),
            "missing evidence content digest")
    identities = receipt.get("identities", {})
    require(isinstance(identities, dict), "invalid live identity records")
    times = []
    for phase in IDENTITY_PHASES:
        item = identities.get(phase, {})
        require(isinstance(item, dict) and item.get("phase") == phase
                and item.get("web") == sha and item.get("api") == sha
                and item.get("expected") == sha, "opening/closing live identities disagree")
        if private:
            require(item.get("deployments") == pins, "private journey observed different deployment identities")
        times.append(timestamp(item.get("observed_at")))
    require(times[0] < times[1] <= timestamp(receipt.get("recorded_at")), "incoherent evidence ordering")
    return receipt


def git(*args):
    try:
        return subprocess.check_output(["git", "-C", str(ROOT), *args], stderr=subprocess.PIPE,
                                       timeout=15)
    except (OSError, subprocess.SubprocessError):
        raise Refused("trusted source object unavailable or not on main") from None


def git_file(sha, name):
    require(isinstance(sha, str) and SHA.fullmatch(sha), "invalid source commit")
    return git("show", f"{sha}:{name}")


def current_main(trusted):
    # Checkout may reset origin/main to the dispatch SHA after fetching history.
    # Resolve the remote independently, then pin objects without changing any ref.
    def resolve():
        result = git("ls-remote", "--exit-code", "origin", "refs/heads/main")
        match = re.fullmatch(rb"([0-9a-f]{40})\trefs/heads/main\n", result)
        require(match is not None, "missing or incoherent current main resolution")
        return match[1].decode("ascii")
    tip = resolve()
    git("fetch", "--no-tags", "--no-write-fetch-head", "--refmap=", "origin", tip)
    require(git("rev-parse", "--verify", f"{tip}^{{commit}}").decode().strip() == tip,
            "current main is not the resolved commit")
    require(resolve() == tip, "current main moved during source resolution; retry required")
    git("merge-base", "--is-ancestor", trusted, tip)
    return tip


def produce(env, xml, policy, contract_bytes, manifest_bytes, *, private_pins=None, private_track_sha256=None):
    sha = env["GITHUB_SHA"]
    require(SHA.fullmatch(sha) and SHA.fullmatch(env["GITHUB_WORKFLOW_SHA"])
            and re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", env["GITHUB_REPOSITORY"]),
            "invalid candidate source identity")
    outcome = env.get("API_DEPLOY_OUTCOME", "")
    require(outcome in ("", "deployed", "skipped", "unconfigured", "failed", "cancelled"),
            "invalid API outcome label")
    require(env.get("API_SOURCE_SHA", "") == "" or SHA.fullmatch(env["API_SOURCE_SHA"]),
            "invalid API source identity")
    require(env.get("JOURNEY_GATE", "") in ("", "success", "failure", "skipped", "cancelled"),
            "invalid legacy gate label")
    receipt = {
        "schema": 1, "repository": env["GITHUB_REPOSITORY"], "environment": "staging",
        "workflow": WORKFLOW, "workflow_sha": env["GITHUB_WORKFLOW_SHA"],
        "event": env["GITHUB_EVENT_NAME"], "ref": env["GITHUB_REF"], "sha": sha,
        "run_id": decimal(env["GITHUB_RUN_ID"]), "run_attempt": decimal(env["GITHUB_RUN_ATTEMPT"]),
        "api": {"job": "staging-api", "deployed": env.get("API_DEPLOYED") == "true",
                "outcome": env.get("API_DEPLOY_OUTCOME", ""), "source_sha": env.get("API_SOURCE_SHA", "")},
        "migration_manifest_sha256": digest(manifest_bytes), "contract_sha256": digest(contract_bytes),
        "policy_sha256": digest(json.dumps(policy, sort_keys=True).encode()),
        "evaluator": "junit-map-v1", "legacy_gate": env.get("JOURNEY_GATE", ""),
        "junit_sha256": digest(xml), "coverage": [], "identities": {},
        "recorded_at": datetime.now(timezone.utc).isoformat(), "result": "incomplete", "reasons": [],
    }
    try:
        contract = approved_contract(policy, contract_bytes)
        private = private_pins is not None
        require(private == (contract.get("journey") == PRIVATE), "producer journey mismatch")
        if private:
            receipt["journey"] = PRIVATE
            provenance = {key: receipt[key] for key in ("run_id", "run_attempt")}
            pins = private_deployments(private_pins, sha, provenance)
            receipt["deployments"] = {lane: {**pin, **provenance} for lane, pin in pins.items()}
        receipt["coverage"], receipt["identities"], track_proofs = junit_evidence(xml, contract)
        if private and all(item["outcome"] == "passed" for item in receipt["coverage"]):
            receipt["private_track"] = private_track_evidence(track_proofs)
        receipt["result"] = "satisfied"
        validate_receipt(receipt, repo=receipt["repository"], sha=sha, run_id=receipt["run_id"],
                         attempt=receipt["run_attempt"], workflow_sha=receipt["workflow_sha"],
                         manifest_hash=digest(manifest_bytes), policy=policy, contract_bytes=contract_bytes,
                         private_track_sha256=private_track_sha256)
    except Refused as error:
        receipt.pop("private_track", None)
        receipt["result"] = "incomplete"
        receipt["reasons"] = [str(error)]
    return receipt


def artifact_name(sha, run_id, attempt, journey=None):
    suffix = f"-{PRIVATE}" if journey == PRIVATE else ""
    return f"staging-admission-{sha}-{run_id}-{attempt}{suffix}"


def read_archive(archive):
    require(0 < len(archive) <= MAX_ARCHIVE, "oversized or absent receipt archive")
    try:
        with zipfile.ZipFile(io.BytesIO(archive)) as bundle:
            infos = bundle.infolist()
            require(len(infos) == 1, "invalid receipt archive member")
            entry = infos[0]
            require(entry.filename == entry.orig_filename == "staging-admission.json"
                    and stat.S_IFMT(entry.external_attr >> 16) in (0, stat.S_IFREG)
                    and 0 < entry.file_size <= MAX_JSON and 0 < entry.compress_size <= MAX_ARCHIVE
                    and entry.compress_type in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED)
                    and not entry.flag_bits & 1, "invalid receipt archive member")
            with bundle.open(entry) as member:
                data = member.read(MAX_JSON + 1)
            require(len(data) == entry.file_size, "receipt length mismatch")
            return parse_json(data)
    except (zipfile.BadZipFile, RuntimeError, OSError, EOFError, zlib.error):
        raise Refused("unreadable receipt archive") from None


class ArtifactRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, request, fp, code, msg, headers, newurl):
        require(urllib.parse.urlsplit(newurl).scheme == "https", "insecure artifact redirect")
        redirected = super().redirect_request(request, fp, code, msg, headers, newurl)
        # GitHub redirects archive downloads to signed storage URLs. Never send
        # the repository token to the storage origin (or an arbitrary redirect).
        if urllib.parse.urlsplit(request.full_url).netloc != urllib.parse.urlsplit(newurl).netloc:
            redirected.remove_header("Authorization")
        return redirected


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        raise Refused("staging identity redirect refused")


class CurrentStagingBuildDrift(Refused):
    def __init__(self, surface):
        super().__init__("current staging identity drift")
        self.surface = surface


def current_identity(env, sha):
    # Same two public read-only identity endpoints as the journey helper. No
    # redirects: the Access pair must never cross to a login/foreign origin.
    raw = env.get("STAGING_BASE_URL", "")
    url = urllib.parse.urlsplit(raw)
    require(url.scheme == "https" and url.hostname and not url.username and not url.password
            and not url.query and not url.fragment and url.path in ("", "/"),
            "missing or invalid staging identity origin")
    require(env.get("CF_ACCESS_CLIENT_ID") and env.get("CF_ACCESS_CLIENT_SECRET"),
            "missing staging identity Access pair")
    opener = urllib.request.build_opener(NoRedirect())
    for surface, path, field in (("Web", "/api/build", "sha"), ("API", "/healthz", "build_sha")):
        request = urllib.request.Request(raw.rstrip("/") + path, headers={
            "User-Agent": "nntune-staging-verifier/1.0",
            "CF-Access-Client-Id": env["CF_ACCESS_CLIENT_ID"],
            "CF-Access-Client-Secret": env["CF_ACCESS_CLIENT_SECRET"],
        })
        try:
            with opener.open(request, timeout=15) as response:
                require(response.status == 200, "staging identity HTTP failure")
                data = parse_json(response.read(MAX_JSON + 1))
            observed = data.get(field) if isinstance(data, dict) else None
            require(isinstance(observed, str) and SHA.fullmatch(observed), "invalid staging build identity")
            if field == "sha":
                require(set(data) == {"sha"}, "invalid web identity shape")
            else:
                require(set(data) == {"ok", "build_sha"} and data["ok"] is True, "invalid API identity shape")
            if observed != sha:
                raise CurrentStagingBuildDrift(surface)
        except (urllib.error.URLError, TimeoutError):
            raise Refused("staging identity evidence unavailable") from None


class Actions:
    def __init__(self, repo, token):
        require(re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repo) and token,
                "missing authenticated repository context")
        self.base = f"https://api.github.com/repos/{repo}/actions/"
        self.token = token
        self.deadline = time.monotonic() + 120
        self.opener = urllib.request.build_opener(ArtifactRedirect())

    def read(self, route, limit=MAX_JSON):
        request = urllib.request.Request(self.base + route, headers={
            "Authorization": f"Bearer {self.token}", "Accept": "application/vnd.github+json",
            "X-GitHub-Api-Version": "2022-11-28",
        })
        remaining = self.deadline - time.monotonic()
        require(remaining > 0, "Actions discovery time budget exhausted")
        try:
            with self.opener.open(request, timeout=min(15, remaining)) as response:
                data = response.read(limit + 1)
            require(time.monotonic() < self.deadline, "Actions discovery time budget exhausted")
            require(len(data) <= limit, "Actions response exceeds bounds")
            return data
        except (urllib.error.URLError, TimeoutError):
            raise Refused("authenticated Actions evidence unavailable") from None

    def api(self, route):
        data = parse_json(self.read(route))
        require(isinstance(data, dict), "invalid Actions object")
        return data

    def listing(self, route, key):
        data = self.api(route + ("&" if "?" in route else "?") + "per_page=100&page=1")
        rows = data.get(key)
        require(isinstance(rows, list) and type(data.get("total_count")) is int
                and 0 <= data["total_count"] <= 100 and len(rows) == data["total_count"],
                f"incomplete or exhausted {key} listing")
        return rows

    def attempt_jobs(self, run_id, attempt):
        return self.jobs(f"runs/{run_id}/attempts/{attempt}/jobs")

    def jobs(self, route):
        query = route + ("&" if "?" in route else "?")
        page_size, max_pages = 100, 10
        reason = "incomplete or exhausted jobs listing"
        jobs, seen, total = [], set(), None
        # Finish the inventory before matching job names or evaluating conflicts.
        for number in range(1, max_pages + 1):
            data = parse_json(self.read(f"{query}per_page={page_size}&page={number}", MAX_JOB_PAGE), MAX_JOB_PAGE)
            count, batch = data.get("total_count"), data.get("jobs")
            require(type(count) is int and 0 <= count <= page_size * max_pages
                    and (total is None or total == count) and isinstance(batch, list)
                    and len(batch) == min(page_size, count - len(jobs)), reason)
            total = count
            for job in batch:
                require(isinstance(job, dict) and isinstance(job.get("name"), str), "invalid jobs row")
                job_id = job.get("id")
                require(type(job_id) is int and job_id > 0 and job_id not in seen, reason)
                seen.add(job_id)
            jobs.extend(batch)
            if len(jobs) == total:
                return jobs
        raise Refused(reason)

    def runs(self, route):
        # GitHub search-filtered run listings expose at most 1,000 results.
        # Refuse at that ceiling, on page drift, duplicates or a short page.
        rows, seen, total = [], set(), None
        for number in range(1, 11):
            data = parse_json(self.read(f"{route}&per_page=100&page={number}", MAX_RUN_PAGE), MAX_RUN_PAGE)
            count, batch = data.get("total_count"), data.get("workflow_runs")
            if number == 1 and type(count) is int and count >= 1000 and isinstance(batch, list) and len(batch) == 100:
                raise RunSearchCeiling("incomplete or exhausted workflow_runs listing")
            require(type(count) is int and 0 <= count < 1000 and isinstance(batch, list)
                    and (total is None or total == count)
                    and len(batch) == min(100, count - len(rows)),
                    "incomplete or exhausted workflow_runs listing")
            total = count
            for run in batch:
                require(isinstance(run, dict), "invalid workflow_runs row")
                rid = decimal(run.get("id"))
                require(rid not in seen, "incomplete or exhausted workflow_runs listing")
                seen.add(rid)
            rows.extend(batch)
            if len(rows) == total:
                return rows
        raise Refused("incomplete or exhausted workflow_runs listing")

    def runs_created(self, base, first, last=None):
        created = f"{first}..{last}" if last else f"%3E%3D{first}"
        try:
            runs = self.runs(f"{base}&created={created}")
        except RunSearchCeiling:
            # Keep the last range open and split only at UTC date boundaries.
            end = last or datetime.now(timezone.utc).date()
            if first >= end:
                raise
            midpoint = first + timedelta(days=(end - first).days // 2)
            yield from self.runs_created(base, first, midpoint)
            yield from self.runs_created(base, midpoint + timedelta(days=1), last)
            return
        for run in runs:
            day = timestamp(run.get("created_at")).astimezone(timezone.utc).date()
            require(day >= first and (last is None or day <= last),
                    "staging run outside requested creation dates")
            yield run

    def conflicts(self, workflow_id, opening, events=("push", "workflow_dispatch")):
        # A creation-only recent window would miss old reruns/queued deploys.
        # GitHub permits reruns within 30 days of the INITIAL run, then bounds
        # execution (including waiting/approval) to 35 days. Include 66 days
        # before the receipt opening, rounded down, plus ALL unresolved runs
        # independently of creation time. See staging-admission.md for sources.
        cutoff = opening.astimezone(timezone.utc).date() - timedelta(days=66)
        found = {}

        def record(run, event):
            require(run.get("head_branch") == "main" and run.get("event") == event
                    and decimal(run.get("workflow_id")) == workflow_id,
                    "staging run outside requested workflow scope")
            rid = decimal(run.get("id"))
            require(rid not in found or found[rid] == run,
                    "staging run changed during conflict discovery")
            found[rid] = run

        # GitHub date ranges include both UTC dates. Use two closed 22-day
        # slices and one open tail per event, subdivided at GitHub's search ceiling.
        # Both writer types share one deadline.
        for event in events:
            base = f"workflows/{workflow_id}/runs?branch=main&event={event}"
            for offset in (0, 22, 44):
                first = cutoff + timedelta(days=offset)
                last = first + timedelta(days=21) if offset < 44 else None
                for run in self.runs_created(base, first, last):
                    record(run, event)
            for status in PENDING_RUN_STATES:
                for run in self.runs(f"{base}&status={status}"):
                    require(run.get("status") == status, "staging run outside requested status")
                    record(run, event)
        return list(found.values())


def diagnose_terminal_push(sha, evidence):
    run = evidence.get("run")
    require(isinstance(run, dict) and SHA.fullmatch(sha) and run.get("head_sha") == sha
            and run.get("path") == WORKFLOW and run.get("head_branch") == "main"
            and run.get("event") == "push" and run.get("status") == "completed"
            and run.get("conclusion") == "failure" and decimal(run.get("run_attempt")) == "1",
            "expected a failed automatic staging push for the selected build")
    run_id = decimal(run.get("id"))
    job_page, annotations = evidence.get("jobs"), evidence.get("annotations")
    require(isinstance(job_page, dict) and isinstance(annotations, list), "incomplete evidence")
    jobs, count = job_page.get("jobs"), job_page.get("total_count")
    require(isinstance(jobs, list) and type(count) is int and count == len(jobs) <= 100
            and all(isinstance(row, dict) for row in (*jobs, *annotations)), "incomplete evidence")

    target = f"Staging run {run_id}, attempt 1"
    if not jobs:
        require(any(note.get("annotation_level") == "failure"
                    and note.get("message") == "Queue is full for concurrency group 'deploy-staging-main'"
                    for note in annotations), "missing workflow queue rejection annotation")
        return (f"{target} was rejected before jobs by the deploy-staging-main queue. "
                "Exact-build qualification is pending. The next eligible automatic staging admission can "
                "provide evidence for the build it runs.")

    journeys = [job for job in jobs if job.get("name") == JOURNEY]
    require(len(journeys) == 1, "missing or ambiguous full journey job")
    job = journeys[0]
    require(decimal(job.get("run_id")) == run_id and decimal(job.get("run_attempt")) == "1"
            and job.get("head_sha") == sha and job.get("status") == "completed"
            and job.get("conclusion") == "failure", "missing matching failed full journey job")
    steps = job.get("steps")
    require(isinstance(steps, list) and all(isinstance(step, dict) for step in steps), "invalid journey steps")
    journey_steps = [step for step in steps if step.get("name") == "Run full journey"]
    require(len(journey_steps) == 1 and journey_steps[0].get("status") == "completed"
            and journey_steps[0].get("conclusion") == "failure", "missing failed full journey step")
    return (f"{target} was admitted, and the full E2E journey failed. "
            "Inspect the journey job and return to candidate qualification.")


def unchanged_by_job(job, opening, source, producer_source_ok, deploy_step):
    reason = "known intervening staging deployment; fresh journey required"
    require(job.get("status") == "completed" and job.get("conclusion") in TERMINAL_CONCLUSIONS, reason)
    if job["conclusion"] == "skipped":
        return
    if timestamp(job.get("completed_at")) <= opening:
        return
    # A failed install/build/schema prerequisite is not a mutation, but only
    # the reviewed producer plus an explicit skipped deploy step proves that.
    steps = job.get("steps", [])
    deploy = [step for step in steps if step.get("name") == deploy_step]
    require(job["conclusion"] == "failure" and len(deploy) == 1
            and deploy[0].get("status") == "completed" and deploy[0].get("conclusion") == "skipped"
            and type(deploy[0].get("number")) is int, reason)
    require(any(step.get("status") == "completed" and step.get("conclusion") == "failure"
                and type(step.get("number")) is int and 0 < step["number"] < deploy[0]["number"]
                for step in steps), reason)
    producer_source_ok(source)


def cwv_only_failure(jobs, journey_job):
    """The journey passed its gates and only the cold-load budget step failed; no other job failed."""
    journeys = [job for job in jobs if job.get("name") == journey_job]
    if len(journeys) != 1 or journeys[0].get("status") != "completed" or journeys[0].get("conclusion") != "failure":
        return False
    if any(job.get("conclusion") not in ("success", "skipped") for job in jobs if job is not journeys[0]):
        return False
    failed = [step.get("name") for step in journeys[0].get("steps", [])
              if step.get("conclusion") not in ("success", "skipped")]
    return failed == [CWV_STEP]


def require_steps(job, names, reason):
    previous = 0
    for name in names:
        steps = [s for s in job.get("steps", []) if s.get("name") == name]
        require(len(steps) == 1 and steps[0].get("status") == "completed"
                and steps[0].get("conclusion") == "success" and type(steps[0].get("number")) is int
                and steps[0]["number"] > previous, reason)
        previous = steps[0]["number"]


def diagnose_pending_push(sha, evidence):
    repo = "TogetherWeOwn/nntunev2"
    run, job_page = evidence.get("run"), evidence.get("jobs")
    require(isinstance(run, dict) and SHA.fullmatch(sha) and run.get("head_sha") == sha
            and run.get("path") == WORKFLOW and run.get("head_branch") == "main"
            and run.get("event") == "push" and decimal(run.get("run_attempt")) == "1"
            and run["conclusion"] is None, "expected an unresolved automatic staging push")
    run_id = decimal(run.get("id"))
    for repository in (run.get("repository"), run.get("head_repository")):
        require(isinstance(repository, dict) and repository.get("full_name") == repo,
                "foreign staging push")
    require(isinstance(job_page, dict), "missing attempt jobs")
    jobs, count = job_page.get("jobs"), job_page.get("total_count")
    require(isinstance(jobs, list) and type(count) is int and count == len(jobs) <= 100,
            "incomplete attempt jobs")

    target = f"Staging run {run_id}, attempt 1"
    api = f"/repos/{repo}/actions"
    if not jobs:
        require(run.get("status") in ("pending", "queued", "requested"), "expected a pending workflow run")
        return (f"{target} was accepted and has no jobs yet. "
                f"Next read: GET {api}/runs/{run_id}/attempts/1/jobs?per_page=100&page=1")

    require(run.get("status") in ("queued", "in_progress"), "expected a run with queued work")
    by_id = {}
    for job in jobs:
        require(isinstance(job, dict) and decimal(job.get("run_id")) == run_id
                and decimal(job.get("run_attempt")) == "1" and job.get("head_sha") == sha,
                "job belongs to a different staging attempt")
        job_id = decimal(job.get("id"))
        require(job_id not in by_id, "duplicate job")
        by_id[job_id] = job
    journeys = [(job_id, job) for job_id, job in by_id.items() if job.get("name") == JOURNEY]
    require(len(journeys) == 1, "missing or ambiguous full journey job")
    job_id, job = journeys[0]
    # Captured queued jobs can populate started_at before runner assignment.
    require(job.get("status") == "queued" and job["conclusion"] is None and job["completed_at"] is None
            and type(job.get("runner_id")) is int and job["runner_id"] == 0
            and job.get("runner_name") == "" and job.get("steps") == [], "journey is not clearly unassigned")
    return (f"{target} has a queued full-journey job {job_id} with no runner assigned. "
            f"Next read: GET {api}/jobs/{job_id}")


def verified_restore(actions, restore_id, *, workflow_id, repo, repository_id, sha, recorded_at):
    """Authenticate a protected disarmed deployment of the selected build."""
    run = actions.api(f"runs/{restore_id}")
    require(decimal(run.get("id")) == restore_id and decimal(run.get("workflow_id")) == workflow_id
            and run.get("path") == WORKFLOW and run.get("head_branch") == "main"
            and run.get("head_sha") == sha and run.get("event") == "workflow_dispatch"
            and decimal(run.get("run_attempt")) == "1"
            and run.get("status") == "completed" and run.get("conclusion") == "success"
            and (recorded_at is None or recorded_at <= timestamp(run.get("created_at"))),
            "wrong protected restoration run")
    created_at = timestamp(run.get("created_at"))
    for key in ("repository", "head_repository"):
        row = run.get(key, {})
        require(row.get("full_name") == repo and decimal(row.get("id")) == repository_id,
                "foreign restoration repository")
    jobs = actions.attempt_jobs(restore_id, "1")
    restore_jobs = {}
    for name, step in {**PRIVATE_DEPLOY_STEPS, RESTORE_JOB: RESTORE_STEP}.items():
        matches = [job for job in jobs if job.get("name") == name]
        require(len(matches) == 1, "missing or ambiguous restoration job")
        (job,) = matches
        require(decimal(job.get("run_id")) == restore_id and decimal(job.get("run_attempt")) == "1"
                and job.get("head_sha") == sha and job.get("status") == "completed"
                and job.get("conclusion") == "success", "restoration job did not pass")
        require_steps(job, (step,), "protected disarmed restoration did not run")
        require(created_at <= timestamp(job.get("started_at")) <= timestamp(job.get("completed_at")),
                "restoration timing mismatch")
        restore_jobs[name] = job
    witness = restore_jobs.pop(RESTORE_JOB)
    started, finished = (timestamp(witness.get(key)) for key in ("started_at", "completed_at"))
    require(all(timestamp(job.get("completed_at")) <= started for job in restore_jobs.values())
            and finished <= timestamp(run.get("updated_at")), "restoration jobs completed out of order")
    return run, finished


def verify(actions, *, repo, repository_id, sha, policy, contract_bytes, manifest_hash,
           producer_source_ok, private_track_sha256=None, restoration_run=None, release=False, release_run=None,
           check_live=None):
    require(isinstance(sha, str) and SHA.fullmatch(sha), "invalid selected candidate")
    require(release_run is None or release and re.fullmatch(r"[1-9][0-9]{0,15}", release_run),
            "invalid held staging release run")
    # Approval absence is a refusal even when every legacy job is green. A
    # post-launch release uses the public journey without a receipt.
    contract_journey = None if release else approved_contract(policy, contract_bytes).get("journey")
    private = contract_journey == PRIVATE
    require(restoration_run is None or (private or release) and isinstance(restoration_run, str)
            and re.fullmatch(r"[1-9][0-9]{0,15}", restoration_run), "invalid restoration run pin")
    deploy_steps = PRIVATE_DEPLOY_STEPS if private else DEPLOY_STEPS
    journey_job = PRIVATE_JOURNEY if private else JOURNEY
    workflow = actions.api("workflows/deploy.yml")
    require(workflow.get("path") == WORKFLOW and workflow.get("state") == "active",
            "wrong staging workflow")
    workflow_id = decimal(workflow.get("id"))
    if release_run:
        run_id, attempt = release_run, "1"
    else:
        runs = actions.runs(f"workflows/{workflow_id}/runs?branch=main&event=push&head_sha={sha}")
        same = [r for r in runs if r.get("head_sha") == sha and r.get("event") == "push"]
        require(same, "no candidate main-push staging run")
        selected = max(same, key=lambda r: int(decimal(r.get("id"))))
        run_id = decimal(selected.get("id"))
        attempt = decimal(selected.get("run_attempt"))
    wrong_attempt = "wrong, superseded or unsuccessful staging attempt"

    def run_identity(run):
        require(decimal(run.get("id")) == run_id and decimal(run.get("run_attempt")) == attempt
                and decimal(run.get("workflow_id")) == workflow_id and run.get("path") == WORKFLOW
                and run.get("head_sha") == source and run.get("head_branch") == "main"
                and run.get("event") == ("workflow_dispatch" if release_run else "push"), wrong_attempt)
        if release_run:
            require(run.get("display_title") == f"Stage release {sha}", "staging dispatch does not bind the held SHA")
        for key in ("repository", "head_repository"):
            require(run.get(key, {}).get("full_name") == repo
                    and decimal(run.get(key, {}).get("id")) == repository_id, "foreign repository producer")

    def run_succeeded(run):
        return run.get("status") == "completed" and run.get("conclusion") == "success"

    run = actions.api(f"runs/{run_id}")
    source = run.get("head_sha", "") if release_run else sha
    require(isinstance(source, str) and SHA.fullmatch(source), "invalid staging producer source")
    run_identity(run)
    status, conclusion = run.get("status"), run.get("conclusion")
    active = status in PENDING_RUN_STATES and conclusion is None
    terminal = status == "completed" and conclusion in TERMINAL_CONCLUSIONS
    # A post-launch release may rest on a run whose only failure is the staging
    # cold-load budget step, after the journey and its evidence gate passed.
    jobs = actions.attempt_jobs(run_id, attempt) if release and not private and terminal else None
    cwv_waived = jobs is not None and conclusion == "failure" and cwv_only_failure(jobs, journey_job)
    require(run_succeeded(run) or cwv_waived or (private and (active or terminal)), wrong_attempt)
    producer_source_ok(source)
    if jobs is None:
        jobs = actions.attempt_jobs(run_id, attempt)
    selected_jobs = {}
    gate = ("gate",) if release_run else ()
    for name in (*deploy_steps, journey_job, *gate):
        matches = [j for j in jobs if j.get("name") == name]
        require(len(matches) == 1, "missing or ambiguous required staging job")
        job = matches[0]
        require(decimal(job.get("run_id")) == run_id and decimal(job.get("run_attempt")) == attempt
                and job.get("head_sha") == source, "required job did not pass in selected attempt")
        selected_jobs[name] = job
    if private:
        completed = [job for job in selected_jobs.values() if job.get("status") == "completed"
                     and job.get("conclusion") in TERMINAL_CONCLUSIONS]
        waiting = [job for job in selected_jobs.values() if active and job.get("status") in PENDING_RUN_STATES
                   and job.get("conclusion") is None]
        require(len(completed) + len(waiting) == len(selected_jobs), "required job did not pass in selected attempt")
        unsuccessful = [job for job in completed if job["conclusion"] != "success"]
        failed = min(unsuccessful, key=lambda job: job["conclusion"] != "failure", default=None)
        if failed or waiting:
            # A rerun can start while its previous attempt's jobs are being read.
            latest = actions.api(f"runs/{run_id}")
            run_identity(latest)
            require((latest.get("status"), latest.get("conclusion")) == (status, conclusion), wrong_attempt)
            job = failed or waiting[0]
            raise PrivateJobRefused(job["name"], run_id, attempt, pending=failed is None)
    require(run_succeeded(run) or cwv_waived, wrong_attempt)
    require(all(job.get("status") == "completed" and (job.get("conclusion") == "success"
                or cwv_waived and job.get("name") == journey_job)
                for job in selected_jobs.values()), "required job did not pass in selected attempt")
    journey = selected_jobs[journey_job]
    if release:
        # No receipt: this attempt's job window is the evidence. Opening is the
        # earliest candidate deploy start, so any later staging writer refuses.
        for lane, step in deploy_steps.items():
            require_steps(selected_jobs[lane], (step,), "required staging deploy step did not pass")
        require_steps(journey, JOURNEY_GATES, "journey and evidence gate steps must succeed in order")
        opening = min(timestamp(selected_jobs[lane].get("started_at")) for lane in deploy_steps)
        if release_run:
            admission = selected_jobs["gate"]
            require_steps(admission, (RELEASE_ADMISSION,), "held staging dispatch was not admitted")
            require(timestamp(admission.get("completed_at")) <= opening, "staging deploy preceded release admission")
        require(max(timestamp(selected_jobs[lane].get("completed_at")) for lane in deploy_steps)
                <= timestamp(journey.get("started_at")), "journey preceded candidate deployment")
        receipt = None
    else:
        if private:
            for lane, step in deploy_steps.items():
                require_steps(selected_jobs[lane], (step,), "required private deploy step did not pass")
            journey_steps = ("Qualify private listening", RECORD, UPLOAD)
        else:
            journey_steps = (*JOURNEY_GATES, RECORD, UPLOAD)
        require_steps(journey, journey_steps, "journey, evaluator and receipt steps must succeed in order")
        name = artifact_name(sha, run_id, attempt, contract_journey)
        query = urllib.parse.urlencode({"name": name})
        artifacts = actions.listing(f"runs/{run_id}/artifacts?{query}", "artifacts")
        matches = [a for a in artifacts if a.get("name") == name]
        require(len(matches) == 1, "missing or ambiguous attempt-bound receipt")
        artifact = matches[0]
        producer = artifact.get("workflow_run", {})
        require(artifact.get("expired") is False and type(artifact.get("size_in_bytes")) is int
                and 0 < artifact["size_in_bytes"] <= MAX_ARCHIVE
                and re.fullmatch(r"sha256:[0-9a-f]{64}", artifact.get("digest", ""))
                and decimal(producer.get("id")) == run_id
                and decimal(producer.get("repository_id")) == repository_id
                and decimal(producer.get("head_repository_id")) == repository_id
                and producer.get("head_branch") == "main" and producer.get("head_sha") == sha,
                "invalid artifact provenance")
        require(timestamp(artifact.get("expires_at")) > datetime.now(timezone.utc), "expired receipt")
        archive = actions.read(f"artifacts/{decimal(artifact.get('id'))}/zip", MAX_ARCHIVE)
        require(len(archive) == artifact["size_in_bytes"], "artifact archive size mismatch")
        require("sha256:" + digest(archive) == artifact["digest"], "artifact content digest mismatch")
        receipt = validate_receipt(read_archive(archive), repo=repo, sha=sha, run_id=run_id, attempt=attempt,
                                   workflow_sha=sha, manifest_hash=manifest_hash,
                                   policy=policy, contract_bytes=contract_bytes, private_track_sha256=private_track_sha256)
        opening = timestamp(receipt["identities"]["build-identity"]["observed_at"])
        closing = timestamp(receipt["identities"]["build-identity-final"]["observed_at"])
        recorded_at = timestamp(receipt["recorded_at"])
        require(timestamp(journey.get("started_at")) <= opening < closing
                <= recorded_at <= timestamp(journey.get("completed_at")),
                "journey timing mismatch")
        for name in deploy_steps:
            require(timestamp(selected_jobs[name].get("completed_at")) <= opening,
                    "journey preceded candidate deployment")
    restored = None
    if restoration_run is not None:
        restored, restored_at = verified_restore(actions, restoration_run, workflow_id=workflow_id,
            repo=repo, repository_id=repository_id, sha=sha,
            recorded_at=None if release else timestamp(journey.get("completed_at")))
        if release:
            require(timestamp(restored.get("updated_at")) <= opening,
                    "release staging journey must follow protected restoration")
    if check_live is not None:
        check_live()
    private_restored = restored is not None and private
    # Per-lane locks are not a reservation. Discover recent/rerunnable runs
    # and every unresolved run, not the workflow's entire lifetime history.
    for other in actions.conflicts(workflow_id, opening):
        other_id = decimal(other.get("id"))
        # Independent runs can redeploy the same commit. The selected run's
        # attempt is checked again below after reading the other writers.
        if other_id == run_id:
            continue
        if private_restored:
            if other_id == restoration_run:
                require(other.get("run_attempt") == restored.get("run_attempt")
                        and other.get("updated_at") == restored.get("updated_at"),
                        "restoration changed during conflict discovery")
                continue
            if timestamp(other.get("created_at")) > restored_at:
                continue
        require(other.get("status") in (*PENDING_RUN_STATES, "completed"),
                "unclassified conflicting staging run")
        if other["status"] == "completed":
            require(other.get("conclusion") in TERMINAL_CONCLUSIONS,
                    "unclassified conflicting staging run conclusion")
            # Completed run metadata is updated after its jobs. A completed
            # pre-opening run cannot conceal a later job in that snapshot.
            if timestamp(other.get("updated_at")) <= opening:
                continue
        # Include ALL attempts: a failed latest rerun must not hide a mutation
        # from an earlier attempt after the candidate journey started.
        other_jobs = actions.jobs(f"runs/{other_id}/jobs?filter=all")
        if release_run and other.get("event") == "push" and other.get("conclusion") == "cancelled" and not other_jobs:
            continue  # Superseded before any job could write staging.
        # A finished diagnostic dispatch can have no staging deploy jobs. A
        # pending dispatch may still start them, even when no job is listed yet.
        if other.get("event") == "push" or other["status"] != "completed":
            require(all(any(job.get("name") == lane for job in other_jobs) for lane in deploy_steps),
                    "missing conflicting staging jobs; fresh journey required")
        if other["status"] != "completed":
            other_attempt = int(decimal(other.get("run_attempt")))
            require(all(any(job.get("name") == lane and job.get("run_attempt") == other_attempt
                            for job in other_jobs) for lane in deploy_steps),
                    "missing current-attempt conflicting staging jobs; fresh journey required")
        for job in other_jobs:
            if job.get("name") in deploy_steps:
                if private_restored and job.get("started_at") and timestamp(job["started_at"]) > restored_at:
                    continue
                unchanged_by_job(job, opening, other.get("head_sha"), producer_source_ok, deploy_steps[job["name"]])
    comparison = actions.api("workflows/private-staging-comparison.yml")
    require(comparison.get("path") == COMPARISON_WORKFLOW, "wrong private staging comparison workflow")
    comparison_runs = actions.conflicts(decimal(comparison.get("id")), opening, ("workflow_dispatch",))
    # A verified release restoration can close earlier comparisons. Ordinary
    # release admission still requires a new push deploy and live identity.
    clean_baseline = restored_at if release and restored is not None else None
    for other in sorted(comparison_runs, key=lambda run: timestamp(run.get("updated_at")), reverse=True):
        updated = timestamp(other.get("updated_at"))
        require(other.get("status") == "completed" and other.get("conclusion") in TERMINAL_CONCLUSIONS and
                updated <= opening, "private staging comparison intervened; fresh journey required")
        if clean_baseline is not None and updated <= clean_baseline:
            continue
        # A completed run can leave Stream armed if cancellation interrupted rollback.
        other_id = decimal(other.get("id"))
        jobs = actions.attempt_jobs(other_id, "1")
        admitted = [job for job in jobs if job.get("name") == "Capture staging baseline"]
        rolled_back = [job for job in jobs if job.get("name") == "Restore staging baseline"]
        require(not jobs or len(admitted) == 1 and
                (admitted[0].get("conclusion") in ("failure", "skipped", "cancelled", "timed_out") or
                 len(rolled_back) == 1 and rolled_back[0].get("conclusion") == "success") and
                all(decimal(job.get("run_id")) == other_id and decimal(job.get("run_attempt")) == "1"
                    and job.get("head_sha") == other.get("head_sha") and job.get("status") == "completed"
                    for job in (*admitted, *rolled_back)),
                "private staging comparison restoration unverified")
        if admitted and admitted[0].get("conclusion") == "success":
            captured = timestamp(admitted[0].get("completed_at"))
            require(captured <= updated, "private staging comparison baseline timing differs")
            clean_baseline = captured if clean_baseline is None else max(clean_baseline, captured)
    # Re-resolve after download and drift discovery: a rerun cannot mix attempts.
    latest = actions.api(f"runs/{run_id}")
    run_identity(latest)
    require(run_succeeded(latest) or cwv_waived and latest.get("conclusion") == "failure", wrong_attempt)
    if restored is not None:
        require(actions.api(f"runs/{restoration_run}") == restored, "restoration changed during verification")
    return receipt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    diagnoses = {"diagnose-terminal-push": ("terminal", diagnose_terminal_push),
                 "diagnose-pending-push": ("pending push", diagnose_pending_push)}
    parser.add_argument("mode", choices=("produce", "produce-private", "verify", "verify-release", "recheck-release-writers", *diagnoses))
    parser.add_argument("candidate_sha", nargs="?", help="pinned source SHA for a diagnose mode")
    args = parser.parse_args()
    if args.mode in diagnoses:
        label, diagnose = diagnoses[args.mode]
        if args.candidate_sha is None:
            parser.error(f"{args.mode} requires the pinned candidate SHA")
        try:
            evidence = parse_json(sys.stdin.buffer.read(MAX_JSON + 1))
        except RecursionError:
            raise Refused(f"{label} evidence is nested too deeply") from None
        print(diagnose(args.candidate_sha, evidence), file=sys.stderr)
        sys.exit(1)
    if args.candidate_sha is not None:
        parser.error("candidate_sha is only for a diagnose mode")
    env = os.environ
    policy = parse_json((ROOT / POLICY).read_bytes())
    contract_bytes = (ROOT / CONTRACT).read_bytes() if (ROOT / CONTRACT).is_file() else b""
    recheck = args.mode == "recheck-release-writers"
    release = args.mode == "verify-release" or recheck
    if not release and args.mode != "verify":
        private = args.mode == "produce-private"
        xml_path = ROOT / ("e2e/private-staging-results/admission.xml" if private else "e2e/test-results/junit.xml")
        with xml_path.open("rb") if xml_path.is_file() else io.BytesIO() as report:
            xml = report.read(MAX_XML + 1)
        require(len(xml) <= MAX_XML, "oversized JUnit")
        pins = parse_json(env.get("PRIVATE_STAGING_DEPLOYMENTS", "").encode()) if private else None
        track_sha256 = digest(git_file(env["GITHUB_SHA"], PRIVATE_TRACK_FILE)) if private else None
        receipt = produce(env, xml, policy, contract_bytes, (ROOT / "migrations/manifest.toml").read_bytes(),
                          private_pins=pins, private_track_sha256=track_sha256)
        (ROOT / "staging-admission.json").write_text(json.dumps(receipt, indent=2) + "\n")
        print("candidate admission receipt: " + receipt["result"])
        return
    sha = env.get("DEPLOY_SHA", "")
    require(SHA.fullmatch(sha), "invalid selected candidate")
    require(env.get("GITHUB_REF") == "refs/heads/main"
            and env.get("GITHUB_EVENT_NAME") == "workflow_dispatch", "verifier must run from trusted main")
    trusted = env.get("GITHUB_SHA", "")
    require(SHA.fullmatch(trusted) and git("rev-parse", "HEAD").decode().strip() == trusted,
            "verifier checkout is not workflow source")
    mode = env.get("DEPLOY_MODE")
    require(mode in ("promote", "bootstrap-maintenance") and (not release or mode == "promote"),
            "invalid production admission mode")
    contract = {} if release else approved_contract(policy, contract_bytes)
    require(release or mode != "promote" or contract.get("journey") == PRIVATE,
            "application promotion requires the approved private-music journey")
    main_tip = current_main(trusted)
    git("merge-base", "--is-ancestor", sha, main_tip)
    private = contract.get("journey") == PRIVATE
    restoration_run = env.get("STAGING_RESTORATION_RUN_ID") or None
    release_run = env.get("STAGING_RELEASE_RUN_ID") or None
    if release and (recheck or "RELEASE_STAGING_HOLD_SHA" in env or release_run):
        require(env.get("RELEASE_STAGING_HOLD_SHA") == sha, "selected candidate does not own the staging release hold")
    require(restoration_run is None or mode == "promote", "restoration is only for app promotion")
    trees = TRUSTED_TREES + (("fixtures/synthetic-flac/private-staging",) if private else ())
    def source_binding(source):
        records = git("ls-tree", "-z", source, "--", *trees, *TRUSTED_FILES)
        entries = dict(row.split(b"\t", 1)[::-1] for row in records.split(b"\0") if row)
        require(set(entries) == {path.encode() for path in (*trees, *TRUSTED_FILES)}
                and all(entries[path.encode()].startswith(b"040000 tree ") for path in trees)
                and all(entries[path.encode()].startswith(b"100644 blob ")
                        or entries[path.encode()].startswith(b"100755 blob ") for path in TRUSTED_FILES),
                "missing or unsupported producer dependency source")
        return records
    def producer_source_ok(source):
        if release_run:
            git("merge-base", "--is-ancestor", sha, source)
            git("merge-base", "--is-ancestor", source, main_tip)
            for name in RELEASE_PRODUCER_FILES:
                require(git_file(sha, name) == git_file(source, name)
                        == git_file(trusted, name) == git_file(main_tip, name),
                        "held staging producer or policy drift; new evidence required")
            return
        require(source_binding(source) == source_binding(trusted) == source_binding(main_tip),
                "relevant producer or trusted policy drift; new evidence required")
    manifest = git_file(sha, "migrations/manifest.toml")
    require(manifest == git_file(main_tip, "migrations/manifest.toml"), "current migration manifest drift")
    actions = Actions(env["GITHUB_REPOSITORY"], env["GITHUB_TOKEN"])
    receipt = verify(actions, repo=env["GITHUB_REPOSITORY"],
                     repository_id=decimal(env["GITHUB_REPOSITORY_ID"]), sha=sha, policy=policy,
                     contract_bytes=contract_bytes, manifest_hash=digest(manifest), producer_source_ok=producer_source_ok,
                     private_track_sha256=digest(git_file(sha, PRIVATE_TRACK_FILE)) if private else None,
                     release=release, release_run=release_run, restoration_run=restoration_run,
                     check_live=(lambda: current_identity(env, sha)) if release and not recheck else None)
    if recheck:
        print("staging hold and writer evidence rechecked after production approval")
        return
    if release:
        print("release SHA staging deploy, journey and live identity verified (not operational acceptance)")
        return
    try:
        if restoration_run:
            print(f"verified_staging_restoration_run={restoration_run}")
        else:
            current_identity(env, sha)
    except CurrentStagingBuildDrift as error:
        if not private:
            raise
        # Retain the validated receipt's provenance. The live read can only
        # report Web/API build SHAs, so compare all three deployments separately.
        print(f"::error::Candidate admission pending for {receipt['sha']}, "
              f"staging run {receipt['run_id']}, attempt {receipt['run_attempt']}. "
              f"The live {error.surface} build differs from the selected build. "
              "Use the authorized read-only deployment records to compare the current Web, API and Stream "
              "build, version and deployment IDs with the selected attempt. "
              "Return to candidate qualification for fresh evidence if staging moved.", file=sys.stderr)
        sys.exit(1)
    if receipt.get("journey") == PRIVATE:
        # Project only validated pins. The artifact can carry fields that the
        # verifier does not read and that must never reach the Actions log.
        pins = {key: receipt[key] for key in (
            "sha", "run_id", "run_attempt", "migration_manifest_sha256", "contract_sha256",
            "policy_sha256", "deployments",
        )}
        pins["schema"] = 1
        pins["artifact_name"] = artifact_name(sha, pins["run_id"], pins["run_attempt"], PRIVATE)
        pins["observed_at"] = {
            phase: timestamp(receipt["identities"][phase]["observed_at"]).astimezone(timezone.utc).isoformat()
            for phase in IDENTITY_PHASES
        }
        print(json.dumps({"verified_private_music_staging": pins}, sort_keys=True))
    print("candidate deployment and applicable journey receipt verified (not operational acceptance)")


def cli():
    try:
        main()
    except PrivateJobRefused as error:
        # This refusal contains only checked-in job names and validated decimal IDs.
        print(f"::error::Candidate admission refused: {error.action}", file=sys.stderr)
        sys.exit(1)
    except (Refused, OSError, KeyError, TypeError, ValueError):
        # Do not echo arbitrary API, XML, URLs or parser content into logs.
        print("::error::Candidate admission refused: missing, unapproved, stale or incoherent evidence", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    cli()
