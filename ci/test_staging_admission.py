#!/usr/bin/env python3
"""Offline fixtures for ci/staging_admission.py (pure evaluator and fake Actions)."""

import base64
import copy
import importlib.util
import io
import json
import os
import re
import stat
import struct
import subprocess
import sys
import tempfile
import textwrap
from datetime import datetime, timedelta, timezone
from pathlib import Path
import unittest
from unittest.mock import patch
import urllib.request
import xml.etree.ElementTree as ET
import zipfile

import production_smoke_admission as smoke_admission
from staging_admission import Refused as SmokeAdmissionRefused

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("staging_admission_under_test", HERE / "staging_admission.py")
sa = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(sa)

SHA = "a" * 40
OTHER_SHA = "b" * 40
REPO = "org/repo"
REPO_ID = 7
WORKFLOW_ID = 5
COMPARISON_ID = 6
RUN_ID = 100
ARTIFACT_ID = 900
MANIFEST = b"[migrations]\n"
NOW = datetime.now(timezone.utc)


def iso(minutes):
    return (NOW + timedelta(minutes=minutes)).isoformat()


CONTRACT = {
    "schema": 1, "evaluator": "junit-map-v1", "spec_revision": "spec-1",
    "criteria": [
        {"id": "signup", "applicable": True,
         "evidence": [{"classname": "journey", "name": "signup", "outcome": "passed"}]},
        {"id": "billing", "applicable": False, "rationale": "not offered in this release"},
    ],
}
CONTRACT_BYTES = json.dumps(CONTRACT).encode()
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
PRIVATE_CASES = ("upload-to-library", "play", "seek", "queue", "anonymous-refused",
                 "unlisted-refused", "revoked-or-expired-refused", "video-off")
PRIVATE_CONTRACT = dict(CONTRACT, journey="private-music", criteria=[
    {"id": name, "applicable": True,
     "evidence": [{"classname": "private-music", "name": name, "outcome": "passed"}]}
    for name in PRIVATE_CASES
])
PRIVATE_CONTRACT_BYTES = json.dumps(PRIVATE_CONTRACT).encode()
PRIVATE_AUDIO = (HERE.parent / "fixtures/synthetic-flac/private-staging/tone-a.flac").read_bytes()
PRIVATE_AUDIO_SHA = sa.digest(PRIVATE_AUDIO)
PRIVATE_TRACK_ID = "00000000-0000-4000-8000-000000000001"
PRIVATE_LISTENER = "00000000-0000-4000-8000-000000000003"


def make_policy(contract_bytes=CONTRACT_BYTES):
    return {"schema": 1, "evaluator": "junit-map-v1", "approvals": [{
        "sha256": sa.digest(contract_bytes), "spec_revision": "spec-1",
        "product_approval": "synthetic-product", "qa_approval": "synthetic-qa"}]}


def make_junit(skip=False, fail=False, omit=False, final_sha=None):
    if final_sha is None:
        final_sha = SHA
    suite = ET.Element("testsuite")
    if not omit:
        case = ET.SubElement(suite, "testcase", classname="journey", name="signup")
        if skip:
            ET.SubElement(case, "skipped")
        if fail:
            ET.SubElement(case, "failure")
    for phase, minutes, web in (("build-identity", -3, SHA), ("build-identity-final", -2, final_sha)):
        classname, name = ORDINARY_IDENTITY_CASES[phase]
        case = ET.SubElement(suite, "testcase", classname=classname, name=name)
        props = ET.SubElement(case, "properties")
        value = {"phase": phase, "web": web, "api": SHA, "expected": SHA, "observed_at": iso(minutes)}
        ET.SubElement(props, "property", name="candidate-identity", value=json.dumps(value))
    return ET.tostring(suite)


def private_pins():
    return {f"staging-{name}": {"worker": f"nntune-{name}-staging", "build_sha": SHA,
            "version_id": f"00000000-0000-4000-8000-{index:012d}",
            "deployment_id": f"10000000-0000-4000-8000-{index:012d}",
            "run_id": str(RUN_ID), "run_attempt": "1"}
            for index, name in enumerate(("web", "api", "stream"), 1)}


def private_report(pins, *, observation_offset=0, **track_overrides):
    suite = ET.Element("testsuite")
    track = {"run_id": str(RUN_ID), "run_attempt": "1", "build_sha": SHA,
             "track_id": PRIVATE_TRACK_ID, "sha256": PRIVATE_AUDIO_SHA} | track_overrides
    for name in PRIVATE_CASES:
        case = ET.SubElement(suite, "testcase", classname="private-music", name=name, retry="0")
        proofs = {"upload-to-library": ("private-publication", "private-library"),
                  "play": ("private-play",), "anonymous-refused": ("private-anonymous-refusal",),
                  "unlisted-refused": ("private-unlisted-refusal",),
                  "revoked-or-expired-refused": ("private-cutoff-refusal",)}
        if name in proofs:
            props = ET.SubElement(case, "properties")
            for proof in proofs[name]:
                value = track
                if proof == "private-cutoff-refusal":
                    value = track | {"cutoff_listener": PRIVATE_LISTENER, "refused_listener": PRIVATE_LISTENER}
                ET.SubElement(props, "property", name=proof, value=json.dumps(value))
    observations = {lane: {k: v for k, v in pin.items() if k not in ("run_id", "run_attempt")}
                    for lane, pin in pins.items()}
    for phase, minutes in (("build-identity", -3), ("build-identity-final", -2)):
        case = ET.SubElement(suite, "testcase", classname="private-music", name=phase, retry="0")
        props = ET.SubElement(case, "properties")
        value = {"phase": phase, "web": SHA, "api": SHA, "expected": SHA,
                 "observed_at": iso(minutes + observation_offset), "deployments": observations}
        ET.SubElement(props, "property", name="candidate-identity", value=json.dumps(value))
    return suite


def make_env(**over):
    env = {"GITHUB_SHA": SHA, "GITHUB_REPOSITORY": REPO, "GITHUB_WORKFLOW_SHA": SHA,
           "GITHUB_EVENT_NAME": "push", "GITHUB_REF": "refs/heads/main", "GITHUB_RUN_ID": str(RUN_ID),
           "GITHUB_RUN_ATTEMPT": "1", "API_DEPLOYED": "true", "API_DEPLOY_OUTCOME": "deployed",
           "API_SOURCE_SHA": SHA, "JOURNEY_GATE": "success"}
    env.update(over)
    return env


def make_zip(members):
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        for name, data in members:
            z.writestr(name, data)
    return buf.getvalue()


class FakeActions(sa.Actions):
    """Real listing/pagination checks over an in-memory route table; no network."""

    def __init__(self, routes, hook=None):
        super().__init__(REPO, "synthetic-token")
        self.routes = routes
        self.hook = hook
        self.calls = []

    def read(self, route, limit=sa.MAX_JSON):
        self.calls.append(route)
        if self.hook:
            self.hook(route, self.routes)
        require = sa.require
        require(route in self.routes, "authenticated Actions evidence unavailable")
        data = self.routes[route]
        if not isinstance(data, bytes):
            data = json.dumps(data).encode()
        require(len(data) <= limit, "Actions response exceeds bounds")
        return data


class StagingRetirementReadbackTests(unittest.TestCase):
    def test_skipped_retirement_requires_actual_deploy_and_prior_scope_confirmation(self):
        repo = {"full_name": "TogetherWeOwn/nntunev2", "id": REPO_ID}
        scope = sa.digest(b'{"fixture":"disposable-tone-a"}')
        current, prior = "runs/100/attempts/2", "runs/90/attempts/1"
        retire = "Retire the selected private staging fixture"

        def run(run_id, attempt, sha, event):
            return {"id": run_id, "run_attempt": attempt, "workflow_id": WORKFLOW_ID,
                    "path": f"{sa.WORKFLOW}@main", "head_sha": sha,
                    "head_branch": "main", "event": event, "status": "completed",
                    "conclusion": "success", "repository": repo, "head_repository": repo}

        def step(name, number=1, started=-10):
            return {"name": name, "number": number, "status": "completed",
                    "conclusion": "success", "started_at": iso(started), "completed_at": iso(started + 1)}

        def job(run, job_id, name, conclusion, *steps):
            return {"id": job_id, "name": name, "status": "completed", "conclusion": conclusion,
                    "run_id": run["id"], "head_sha": run["head_sha"], "steps": list(steps)}

        candidate_run = run(100, 2, SHA, "push")
        cleanup_run = run(90, 1, OTHER_SHA, "workflow_dispatch") | {"path": sa.WORKFLOW}
        clean = {"actions": {
            current: candidate_run,
            f"{current}/jobs": page("jobs", [
                job(candidate_run, 101, retire, "skipped"),
                job(candidate_run, 102, "staging-web", "success", step("Deploy to staging")),
                job(candidate_run, 103, "staging-api", "success", step("Deploy api to staging")),
                job(candidate_run, 104, "post-deploy private music journey", "skipped"),
            ]),
            prior: cleanup_run,
            f"{prior}/jobs": page("jobs", [job(cleanup_run, 400, retire, "success",
                step("Verify the pinned staging disable deployment", started=-15),
                step("Retire the selected tone A versions once", 2, started=-14),
            ) | {"completed_at": iso(-11)}]),
        }, "retirement": {"run_id": 90, "sha": OTHER_SHA, "job_id": 400,
                          "scope_sha256": scope, "verdict": "Private staging fixture cleanup: confirmed"}}
        aborted = copy.deepcopy(clean)
        aborted["actions"][current]["conclusion"] = "failure"
        _, web, api, _ = aborted["actions"][f"{current}/jobs"]["jobs"]
        web.update(conclusion="skipped", steps=[])
        api.update(conclusion="failure", steps=[
            step("Install prerequisites") | {"conclusion": "failure"},
            step("Deploy api to staging", 2) | {"conclusion": "skipped"},
        ])
        unconfigured = copy.deepcopy(clean)
        unconfigured["actions"][f"{current}/jobs"]["jobs"][2]["steps"][0]["conclusion"] = "skipped"
        armed = copy.deepcopy(clean)
        armed["actions"][f"{current}/jobs"]["jobs"][3]["conclusion"] = "success"
        wrong_attempt = copy.deepcopy(clean)
        wrong_attempt["actions"][f"{current}/jobs"]["jobs"][1]["run_attempt"] = 1
        wrong_ref = copy.deepcopy(clean)
        wrong_ref["actions"][current]["path"] = f"{sa.WORKFLOW}@other"
        late = copy.deepcopy(clean)
        late["actions"][f"{prior}/jobs"]["jobs"][0]["completed_at"] = iso(-9)
        impossible = copy.deepcopy(clean)
        impossible["actions"][f"{prior}/jobs"]["jobs"][0]["completed_at"] = iso(-16)
        truncated = copy.deepcopy(clean)
        truncated["actions"][f"{prior}/jobs"]["total_count"] += 1

        def receipt_changed(**fields):
            return clean | {"retirement": clean["retirement"] | fields}

        def step_completion_changed(index, completed_at):
            changed = copy.deepcopy(clean)
            changed["actions"][f"{prior}/jobs"]["jobs"][0]["steps"][index]["completed_at"] = completed_at
            return changed

        cmd = [sys.executable, "-I", "-B", str(HERE / "staging_retirement_readback.py"),
               SHA, "100", "2", scope]
        for label, evidence, expected in (
            ("already cleared", clean, 0),
            ("pre-deploy abort", aborted, 1),
            ("green API job with a skipped deploy step", unconfigured, 1),
            ("candidate ran the private music journey", armed, 1),
            ("another attempt's deploy job", wrong_attempt, 1),
            ("foreign workflow ref", wrong_ref, 1),
            ("cleanup completed after deployment started", late, 1),
            ("cleanup completed before its protected steps started", impossible, 1),
            ("containment overlaps retirement", step_completion_changed(0, iso(-13)), 1),
            ("retirement step ends after its job", step_completion_changed(1, iso(-10)), 1),
            ("retirement step ends before it starts", step_completion_changed(1, iso(-15)), 1),
            ("containment completion missing", step_completion_changed(0, None), 1),
            ("incomplete prior jobs page", truncated, 1),
            ("missing prior receipt", {"actions": clean["actions"]}, 1),
            ("different scope bytes", receipt_changed(scope_sha256="c" * 64), 1),
            ("different job's verdict", receipt_changed(job_id=401), 1),
            ("missing positive verdict", receipt_changed(verdict=""), 1),
        ):
            with self.subTest(label=label):
                result = subprocess.run(cmd, input=json.dumps(evidence), capture_output=True, text=True,
                                        timeout=5, env={})
                self.assertEqual(result.returncode, expected, result.stderr)
                self.assertEqual(result.stderr, "")
                if expected:
                    self.assertTrue(result.stdout.startswith("Private staging fixture retirement: pending ("))
                else:
                    self.assertEqual(result.stdout, "Private staging fixture retirement: already cleared\n")


def page(key, rows, total=None):
    return {"total_count": len(rows) if total is None else total, key: rows}


def artifact_listing(name):
    return f"runs/{RUN_ID}/artifacts?name={name}&per_page=100&page=1"


class World:
    """Coherent synthetic run: one main-push attempt, three green jobs, one receipt."""

    def __init__(self, env=None, xml=None, policy=None, contract_bytes=CONTRACT_BYTES, manifest=MANIFEST,
                 private_deployments=None):
        self.policy = policy or make_policy(contract_bytes)
        self.contract_bytes = contract_bytes
        self.manifest = manifest
        self.receipt = sa.produce(make_env(**(env or {})), xml or make_junit(), self.policy,
                                  contract_bytes, manifest, private_pins=private_deployments,
                                  private_track_sha256=PRIVATE_AUDIO_SHA)
        self.artifact_name = sa.artifact_name(SHA, RUN_ID, 1, self.receipt.get("journey"))
        self.workflow = {"id": WORKFLOW_ID, "path": sa.WORKFLOW, "state": "active"}
        repo = {"full_name": REPO, "id": REPO_ID}
        self.run = {"id": RUN_ID, "run_attempt": 1, "workflow_id": WORKFLOW_ID, "path": sa.WORKFLOW,
                    "head_sha": SHA, "head_branch": "main", "event": "push", "status": "completed",
                    "conclusion": "success", "repository": repo, "head_repository": dict(repo),
                    "created_at": iso(-20), "updated_at": iso(5)}
        self.runs = [self.run]
        self.comparisons = []
        self.others = {}
        self.next_job_id = 1
        self.jobs = [self.job("staging-web", -10), self.job("staging-api", -10),
                     self.job(sa.JOURNEY, 5, started=-9, steps=[
                         self.step("Run full journey", 1), self.step(
                             "Enforce journey evidence gate (all-skipped must fail)", 2),
                         self.step(sa.RECORD, 3), self.step(sa.UPLOAD, 4)])]
        self.artifact = None
        self.archive = None
        self.set_archive()

    @staticmethod
    def step(name, number, conclusion="success"):
        return {"name": name, "number": number, "status": "completed", "conclusion": conclusion}

    def job(self, name, done, started=-15, steps=None):
        job_id = self.next_job_id
        self.next_job_id += 1
        return {"id": job_id, "name": name, "run_id": RUN_ID, "run_attempt": 1, "head_sha": SHA, "status": "completed",
                "conclusion": "success", "started_at": iso(started), "completed_at": iso(done),
                "steps": steps or []}

    def set_archive(self, archive=None):
        self.archive = archive if archive is not None else make_zip(
            [("staging-admission.json", json.dumps(self.receipt))])
        self.artifact = {
            "id": ARTIFACT_ID, "name": self.artifact_name,
            "expired": False,
            "size_in_bytes": len(self.archive), "digest": "sha256:" + sa.digest(self.archive),
            "expires_at": iso(60 * 24),
            "workflow_run": {"id": RUN_ID, "repository_id": REPO_ID, "head_repository_id": REPO_ID,
                             "head_branch": "main", "head_sha": SHA}}

    def add_other(self, conclusion, status="completed", job="staging-api"):
        other = {"id": 101, "run_attempt": 1, "event": "push", "head_sha": OTHER_SHA,
                 "head_branch": "main", "workflow_id": WORKFLOW_ID,
                 "created_at": iso(-1), "updated_at": iso(-1), "status": status,
                 "conclusion": "success" if status == "completed" else None}
        self.runs.append(other)
        other_lane = "staging-web" if job == "staging-api" else "staging-api"
        self.others[101] = [
            dict(self.job(job, -1), run_id=101, head_sha=OTHER_SHA, status=status, conclusion=conclusion),
            dict(self.job(other_lane, -1), run_id=101, head_sha=OTHER_SHA, conclusion="skipped"),
        ]

    def routes(self, artifacts=None, jobs=None):
        base = "?per_page=100&page=1"
        r = {
            "workflows/deploy.yml": self.workflow,
            "workflows/private-staging-comparison.yml": {"id": COMPARISON_ID, "path": sa.COMPARISON_WORKFLOW},
            f"workflows/{WORKFLOW_ID}/runs?branch=main&event=push&per_page=100&page=1":
                page("workflow_runs", self.runs),
            f"runs/{RUN_ID}": self.run,
            f"runs/{RUN_ID}/attempts/1/jobs{base}": jobs or page("jobs", self.jobs),
            artifact_listing(self.artifact_name): artifacts or page(
                "artifacts", [self.artifact] if self.artifact is not None else []),
        }
        if self.artifact is not None:
            r[f"artifacts/{ARTIFACT_ID}/zip"] = self.archive
        # Discovery fixtures expose only the bounded queries. The unfiltered
        # lifetime endpoint remains above to demonstrate that it is not needed.
        candidate = [run for run in self.runs if run.get("head_sha") == SHA and run.get("event") == "push"]
        queries = {f"head_sha={SHA}": candidate, f"head_sha={OTHER_SHA}": []}
        for status in ("queued", "in_progress", "waiting", "pending", "requested"):
            queries[f"status={status}"] = [run for run in self.runs if run.get("status") == status]
        opening = sa.timestamp(self.receipt["identities"]["build-identity"]["observed_at"])
        opening_day = opening.astimezone(timezone.utc).date()
        dated = [(sa.timestamp(run["created_at"]).astimezone(timezone.utc).date(), run) for run in self.runs]
        for start, end in ((66, 45), (44, 23), (22, None)):
            first = opening_day - timedelta(days=start)
            last = opening_day - timedelta(days=end) if end is not None else None
            query = f"created={first}..{last}" if last else f"created=%3E%3D{first}"
            queries[query] = [run for day, run in dated if day >= first and (last is None or day <= last)]
        for query, rows in queries.items():
            events = ("push",) if query.startswith("head_sha=") else ("push", "workflow_dispatch")
            for event in events:
                matching = [run for run in rows if run.get("event") == event]
                for start in range(0, max(1, len(matching)), 100):
                    route = (f"workflows/{WORKFLOW_ID}/runs?branch=main&event={event}&{query}"
                             f"&per_page=100&page={start // 100 + 1}")
                    r[route] = page("workflow_runs", matching[start:start + 100], total=len(matching))
            if not query.startswith("head_sha="):
                # The comparison fixture includes only runs from the open date slice.
                matching = [run for run in self.comparisons if query.startswith("created=%3E")
                            or query == f"status={run['status']}"]
                route = (f"workflows/{COMPARISON_ID}/runs?branch=main&event=workflow_dispatch&{query}"
                         "&per_page=100&page=1")
                r[route] = page("workflow_runs", matching)
        for rid, jobs_ in self.others.items():
            r[f"runs/{rid}/attempts/1/jobs{base}"] = page("jobs", jobs_)
            r[f"runs/{rid}/jobs?filter=all&per_page=100&page=1"] = page("jobs", jobs_)
        return r

    def verify(self, routes=None, hook=None, **over):
        args = dict(repo=REPO, repository_id=str(REPO_ID), sha=SHA, policy=self.policy,
                    contract_bytes=self.contract_bytes, manifest_hash=sa.digest(self.manifest),
                    producer_source_ok=lambda source: None, private_track_sha256=PRIVATE_AUDIO_SHA)
        args.update(over)
        return sa.verify(FakeActions(routes or self.routes(), hook), **args)

    def verify_with_actions(self, actions):
        return sa.verify(actions, repo=REPO, repository_id=str(REPO_ID), sha=SHA,
                         policy=self.policy, contract_bytes=self.contract_bytes,
                         manifest_hash=sa.digest(self.manifest), producer_source_ok=lambda source: None,
                         private_track_sha256=PRIVATE_AUDIO_SHA)


class Base(unittest.TestCase):
    def refused(self, reason, fn, *a, **kw):
        with self.assertRaisesRegex(sa.Refused, reason):
            fn(*a, **kw)

    def assertWorldRefused(self, world, reason, **kw):
        self.refused(reason, world.verify, **kw)


class PrivateWorld(World):
    def __init__(self, report=None):
        pins = private_pins()
        super().__init__(env={"JOURNEY_GATE": ""}, xml=ET.tostring(private_report(pins) if report is None else report),
                         contract_bytes=PRIVATE_CONTRACT_BYTES, private_deployments=pins)
        self.jobs = [self.job(lane, -10, steps=[self.step(step, 1)]) for lane, step in (
            ("staging-web", "Deploy to staging"), ("staging-api", "Deploy api to staging"),
            ("staging-stream", "Deploy stream to staging"))]
        self.jobs.append(self.job("post-deploy private music journey", 5, started=-9, steps=[
            self.step("Qualify private listening", 1), self.step(sa.RECORD, 2), self.step(sa.UPLOAD, 3)]))


class PrivateAdmissionTests(Base):
    def test_exact_private_receipt(self):
        world = PrivateWorld()
        receipt = world.verify()
        self.assertEqual(receipt["coverage"], [{"id": name, "outcome": "passed"} for name in PRIVATE_CASES])
        self.assertEqual(receipt["deployments"], private_pins())
        self.assertEqual(receipt["private_track"], {"run_id": str(RUN_ID), "run_attempt": "1",
                         "build_sha": SHA, "track_id": PRIVATE_TRACK_ID, "sha256": PRIVATE_AUDIO_SHA})
        self.assertTrue(world.artifact["name"].endswith("-private-music"))

    def test_private_receipt_rejects_a_different_staging_environment(self):
        world = PrivateWorld()
        receipt = world.verify()
        self.assertEqual(receipt["environment"], "staging")
        self.assertEqual(receipt["result"], "satisfied")

        # Keep the run, attempt and build fixed, and repack with a valid digest.
        world.receipt["environment"] = "staging-isolated"
        world.set_archive()
        self.assertWorldRefused(world, "^receipt source, producer or attempt mismatch$")

    def test_pinned_same_build_restoration_closes_the_private_evidence_window(self):
        world = PrivateWorld()
        restore = dict(world.run, id=101, event="workflow_dispatch", created_at=iso(6), updated_at=iso(11))
        world.runs.append(restore)
        world.others[101] = [
            dict(world.job(lane, 9, started=7, steps=[world.step(step, 1)]), run_id=101)
            for lane, step in sa.PRIVATE_DEPLOY_STEPS.items()
        ]
        world.others[101].append(dict(world.job(sa.RESTORE_JOB, 10, started=9,
                                                steps=[world.step(sa.RESTORE_STEP, 1)]), run_id=101))
        routes = world.routes()
        routes["runs/101"] = restore
        self.assertWorldRefused(world, "intervening staging deployment", routes=routes)
        self.assertEqual(world.verify(routes=routes, restoration_run="101"), world.receipt)

        # A writer after closeout has no bearing on the completed staging interval.
        world.runs.append(dict(restore, id=102, created_at=iso(12), updated_at=iso(15), head_sha=OTHER_SHA))
        routes = world.routes()
        routes["runs/101"] = restore
        self.assertEqual(world.verify(routes=routes, restoration_run="101"), world.receipt)

        # The same writer before closeout must still be rejected.
        world.runs[-1]["created_at"] = iso(8)
        world.others[102] = [dict(world.job("staging-api", 9, started=8), run_id=102, head_sha=OTHER_SHA)]
        routes = world.routes()
        routes["runs/101"] = restore
        self.assertWorldRefused(world, "intervening staging deployment", routes=routes, restoration_run="101")

        world.others[101][-1]["steps"][0]["conclusion"] = "skipped"
        self.assertWorldRefused(world, "protected disarmed restoration did not run",
                                routes=routes, restoration_run="101")

    def test_restore_refuses_untrusted_or_changed_run(self):
        world = PrivateWorld()
        restore = dict(world.run, id=101, event="workflow_dispatch", created_at=iso(6), updated_at=iso(12))
        world.runs.append(restore)
        world.others[101] = [dict(world.job(lane, 9, started=7, steps=[world.step(step, 1)]), run_id=101)
                             for lane, step in sa.PRIVATE_DEPLOY_STEPS.items()]
        world.others[101].append(dict(world.job(sa.RESTORE_JOB, 11, started=10,
                                                steps=[world.step(sa.RESTORE_STEP, 1)]), run_id=101))
        routes = world.routes()
        for change in ({"run_attempt": 2}, {"head_sha": OTHER_SHA}, {"event": "push"}, {"created_at": iso(4)},
                       {"repository": {"id": 8, "full_name": "other/repo"}}, {"updated_at": iso(10)}):
            with self.subTest(change=change):
                routes["runs/101"] = dict(restore, **change)
                self.assertWorldRefused(world, "restoration", routes=routes, restoration_run="101")
        routes["runs/101"] = restore
        self.assertWorldRefused(world, "invalid restoration run pin", routes=routes, restoration_run="01")
        reads = []

        def rerun(path, snapshot):
            if path == "runs/101":
                reads.append(path)
                if len(reads) == 2:
                    snapshot[path] = dict(restore, run_attempt=2)

        self.assertWorldRefused(world, "restoration changed during verification", routes=routes,
                                restoration_run="101", hook=rerun)

    def test_restore_readback_requires_disarmed_stream_api_and_stable_allocation(self):
        script = HERE.parent / ".github/scripts/private_staging_evidence.py"
        spec = importlib.util.spec_from_file_location("private_staging_evidence", script)
        evidence = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(evidence)
        pins = private_pins()

        def exercise(lane=None, binding=None, drift=False):
            api_reads = []

            def read(worker):
                pin = pins["staging-" + worker.split("-")[1]]
                if worker == "nntune-api-staging":
                    api_reads.append(worker)
                deployed = dict(id=pin["deployment_id"], strategy="percentage",
                                versions=[{"version_id": pin["version_id"], "percentage": 100}])
                if drift and len(api_reads) == 3 and worker == "nntune-api-staging":
                    deployed["id"] = pin["version_id"]
                return {"deployments": [deployed]}

            def version(path, _token):
                kind = "stream" if "/nntune-stream-staging/" in path else "api"
                bindings = [{"name": "BUILD_SHA", "type": "plain_text", "text": SHA}]
                if kind == "stream" and lane != kind:
                    bindings.append({"name": "PRIVATE_PLAYBACK_ENABLED", "type": "plain_text", "text": "false"})
                if kind == lane and binding is not None:
                    bindings.append(binding)
                return {"id": path.rsplit("/", 1)[1], "resources": {"bindings": bindings}}

            with patch.dict(evidence.os.environ, {"SUBSONIC_STAGING_WORKERS_READ_TOKEN": "fixture",
                                                 "CLOUDFLARE_ACCOUNT_ID": "a" * 32}), \
                    patch.object(evidence.admission, "current_identity"), \
                    patch.object(evidence, "provider", return_value=read), \
                    patch.object(evidence.identity, "provider_result", side_effect=version):
                return evidence.confirm_disarmed_restore(SHA)

        self.assertEqual(exercise()["build_sha"], SHA)
        for case in (("stream", None, False),
                     ("api", {"name": "PRIVATE_TRIAL_UPLOAD_ENABLED", "type": "plain_text", "text": "true"}, False),
                     ("api", {"name": "PRIVATE_PLAYBACK_ENABLED", "type": "plain_text", "text": "true"}, False),
                     ("api", {"name": "PRIVATE_PLAYBACK_ENABLED", "type": "secret_text"}, False),
                     (None, None, True)):
            with self.subTest(case=case), self.assertRaises((evidence.admission.Refused, evidence.identity.Unavailable)):
                exercise(*case)

    def test_private_receipt_timing_matches_selected_attempt_job_start(self):
        world = PrivateWorld()
        world.receipt["recorded_at"] = iso(-1)
        world.set_archive()
        journey = world.jobs[-1]

        journey["started_at"] = world.receipt["identities"]["build-identity"]["observed_at"]
        self.assertEqual(world.verify()["result"], "satisfied")

        # Keep the same archive and attempt pins with all receipt times before job start.
        journey["started_at"] = iso(0)
        self.assertWorldRefused(world, "^journey timing mismatch$")

    def test_green_report_cannot_mix_private_track_fragments(self):
        pins = private_pins()
        for proof, field, foreign in (
            ("private-publication", "run_id", str(RUN_ID - 1)),
            ("private-library", "build_sha", OTHER_SHA),
            ("private-play", "track_id", "00000000-0000-4000-8000-000000000002"),
            ("private-anonymous-refusal", "run_id", str(RUN_ID - 1)),
            ("private-unlisted-refusal", "sha256", "0" * 64),
            ("private-cutoff-refusal", "run_attempt", "2"),
        ):
            with self.subTest(proof=proof, field=field):
                mixed = private_report(pins)
                path = f".//property[@name='{proof}']"
                mixed.find(path).set("value", private_report(pins, **{field: foreign}).find(path).get("value"))
                world = PrivateWorld(mixed)
                self.assertEqual(world.receipt["coverage"],
                                 [{"id": name, "outcome": "passed"} for name in PRIVATE_CASES])
                self.assertEqual(world.receipt["reasons"], ["private journey observed different tracks, builds or attempts"])
                self.assertNotIn("private_track", world.receipt)
                self.assertWorldRefused(world, "private track evidence")

    def test_green_report_requires_each_private_track_observation_once(self):
        for defect in ("missing", "duplicate", "misplaced"):
            with self.subTest(defect=defect):
                pins = private_pins()
                report = private_report(pins)
                upload = report.find("testcase[@name='upload-to-library']/properties")
                library = upload.find("property[@name='private-library']")
                if defect == "duplicate":
                    upload.append(copy.deepcopy(library))
                else:
                    upload.remove(library)
                    if defect == "misplaced":
                        report.find("testcase[@name='play']/properties").append(library)
                receipt = sa.produce(make_env(), ET.tostring(report), make_policy(PRIVATE_CONTRACT_BYTES),
                                     PRIVATE_CONTRACT_BYTES, MANIFEST, private_pins=pins,
                                     private_track_sha256=PRIVATE_AUDIO_SHA)
                self.assertEqual(receipt["result"], "incomplete")
                self.assertIn("private track evidence", receipt["reasons"][0])

    def test_green_cutoff_requires_matching_listener_aliases(self):
        for aliases in ({}, {"cutoff_listener": PRIVATE_LISTENER},
                        {"cutoff_listener": "bad", "refused_listener": "bad"},
                        {"cutoff_listener": PRIVATE_LISTENER, "refused_listener": PRIVATE_TRACK_ID}):
            with self.subTest(aliases=aliases):
                report = private_report(private_pins())
                cutoff = report.find(".//property[@name='private-cutoff-refusal']")
                value = json.loads(cutoff.get("value"))
                del value["cutoff_listener"], value["refused_listener"]
                cutoff.set("value", json.dumps(value | aliases))
                receipt = PrivateWorld(report).receipt
                self.assertEqual(receipt["result"], "incomplete")
                self.assertEqual(receipt["reasons"], ["private cutoff refusal does not identify the invited listener"])

    def test_green_report_requires_private_play_observation(self):
        report = private_report(private_pins())
        complete = PrivateWorld(report).receipt
        self.assertEqual(complete["result"], "satisfied")

        play = report.find("testcase[@name='play']/properties")
        play.remove(play.find("property[@name='private-play']"))

        incomplete = PrivateWorld(report).receipt
        self.assertEqual(incomplete["coverage"], complete["coverage"])
        self.assertEqual(incomplete["result"], "incomplete")
        self.assertEqual(incomplete["reasons"], ["missing private track evidence"])
        self.assertNotIn("private_track", incomplete)

    def test_private_track_must_match_selected_run_build_and_fixture(self):
        for field, foreign in (("run_id", str(RUN_ID - 1)), ("run_attempt", "2"),
                               ("build_sha", OTHER_SHA), ("sha256", "0" * 64)):
            with self.subTest(field=field):
                world = PrivateWorld(private_report(private_pins(), **{field: foreign}))
                self.assertEqual(world.receipt["result"], "incomplete")
                self.assertIn("private track evidence", world.receipt["reasons"][0])
                # Also reject a substituted summary in an otherwise green, digest-correct receipt.
                world = PrivateWorld()
                world.receipt["private_track"][field] = foreign
                world.set_archive()
                self.assertWorldRefused(world, "private track evidence")

    def test_private_receipt_requires_reviewed_policy_and_private_job(self):
        world = PrivateWorld()
        world.receipt["approved"] = True
        world.set_archive()
        empty_policy = dict(world.policy, approvals=[])
        self.assertWorldRefused(world, "unavailable or ambiguous", policy=empty_policy)
        world.jobs[-1] = World().jobs[-1]
        self.assertWorldRefused(world, "missing or ambiguous required staging job")

    def test_ordinary_report_and_producer_cannot_supply_private_cases(self):
        pins = private_pins()
        policy = make_policy(PRIVATE_CONTRACT_BYTES)
        for xml, args in ((make_junit(), {"private_pins": pins}), (ET.tostring(private_report(pins)), {})):
            receipt = sa.produce(make_env(), xml, policy, PRIVATE_CONTRACT_BYTES, MANIFEST, **args)
            self.assertEqual(receipt["result"], "incomplete")

    def test_contract_cannot_exclude_or_substitute_upload_case(self):
        for evidence in (None, [{"classname": "fixture", "name": "uploaded", "outcome": "passed"}]):
            contract = copy.deepcopy(PRIVATE_CONTRACT)
            upload = contract["criteria"][0]
            if evidence is None:
                upload.update(applicable=False, rationale="fixture already published")
            else:
                upload["evidence"] = evidence
            data = json.dumps(contract).encode()
            self.refused("private.*(criteria|criterion)", sa.approved_contract, make_policy(data), data)

    def test_upload_case_must_pass_once_on_first_attempt(self):
        pins = private_pins()
        for outcome in ("absent", "skipped", "failure", "flakyFailure", "duplicate", "retried", "unknown-retry"):
            with self.subTest(outcome=outcome):
                suite = private_report(pins)
                case = suite.find("testcase[@name='upload-to-library']")
                if outcome == "absent":
                    suite.remove(case)
                elif outcome == "duplicate":
                    suite.append(copy.deepcopy(case))
                elif outcome == "retried":
                    case.set("retry", "1")
                elif outcome == "unknown-retry":
                    del case.attrib["retry"]
                else:
                    ET.SubElement(case, outcome).text = "synthetic diagnostic"
                receipt = sa.produce(make_env(), ET.tostring(suite), make_policy(PRIVATE_CONTRACT_BYTES),
                                     PRIVATE_CONTRACT_BYTES, MANIFEST, private_pins=pins)
                self.assertEqual(receipt["result"], "incomplete")
                self.assertEqual(receipt["coverage"][0]["outcome"], "incomplete")
                self.assertNotIn("synthetic diagnostic", json.dumps(receipt))

    def test_private_receipt_requires_selected_run_workflow(self):
        world = PrivateWorld()
        routes = world.routes()
        self.assertEqual(world.verify(routes=routes)["result"], "satisfied")

        # Change only the selected run lookup. The receipt and attempt pins still match.
        for field, foreign in (("workflow_id", WORKFLOW_ID + 1),
                               ("path", ".github/workflows/other.yml")):
            with self.subTest(field=field):
                foreign_run = dict(world.run, **{field: foreign})
                self.assertWorldRefused(world, "^wrong, superseded or unsuccessful staging attempt$",
                                        routes={**routes, f"runs/{RUN_ID}": foreign_run})

    def test_private_jobs_and_deploy_steps_must_belong_to_the_attempt(self):
        world = PrivateWorld()
        stream = world.jobs[2]
        stream["run_attempt"] = 2
        self.assertWorldRefused(world, "did not pass in selected attempt")
        stream["run_attempt"] = 1
        stream["steps"][0]["conclusion"] = "skipped"
        self.assertWorldRefused(world, "private deploy step did not pass")
        stream["steps"][0]["conclusion"] = "success"
        world.jobs[-1]["steps"].pop(1)
        self.assertWorldRefused(world, "must succeed in order")

    def test_private_receipt_rejects_other_root_attempt_or_deployment(self):
        for field, value, reason in (("run_id", "99", "run or attempt mismatch"),
                                     ("run_attempt", "2", "run or attempt mismatch"),
                                     ("build_sha", OTHER_SHA, "invalid private deployment identity"),
                                     ("version_id", "30000000-0000-4000-8000-000000000001", "different deployment"),
                                     ("deployment_id", "40000000-0000-4000-8000-000000000001", "different deployment")):
            with self.subTest(field=field):
                world = PrivateWorld()
                world.receipt["deployments"]["staging-stream"][field] = value
                world.set_archive()
                self.assertWorldRefused(world, reason)
        world = PrivateWorld()
        world.artifact["name"] = sa.artifact_name(SHA, RUN_ID, 1)
        self.assertWorldRefused(world, "missing or ambiguous attempt-bound receipt")

    def test_private_producer_refuses_a_different_closing_identity(self):
        pins = private_pins()
        suite = private_report(pins)
        prop = suite.find("testcase[@name='build-identity-final']/properties/property")
        closing = json.loads(prop.get("value"))
        closing["deployments"]["staging-web"]["deployment_id"] = pins["staging-api"]["deployment_id"]
        prop.set("value", json.dumps(closing))
        receipt = sa.produce(make_env(), ET.tostring(suite), make_policy(PRIVATE_CONTRACT_BYTES),
                             PRIVATE_CONTRACT_BYTES, MANIFEST, private_pins=pins,
                             private_track_sha256=PRIVATE_AUDIO_SHA)
        self.assertEqual(receipt["result"], "incomplete")
        self.assertEqual(receipt["reasons"], ["private journey observed different deployment identities"])

    def test_intervening_stream_mutation_from_another_same_sha_run_refuses(self):
        world = PrivateWorld()
        world.add_other("skipped")
        other_id = RUN_ID - 1
        world.runs[-1].update(id=other_id, head_sha=SHA)
        jobs = world.others[other_id] = world.others.pop(101)
        stream = dict(world.job("staging-stream", -1), run_id=other_id, conclusion="skipped")
        jobs.append(stream)
        self.assertEqual(world.verify()["result"], "satisfied")
        stream["conclusion"] = "success"
        self.assertWorldRefused(world, "intervening staging deployment")

    def test_same_run_private_rerun_selects_only_the_current_attempt_artifact(self):
        world = PrivateWorld(private_report(private_pins(), observation_offset=-40))
        world.receipt["recorded_at"] = iso(-40)
        world.set_archive()
        prior_artifact = world.artifact
        prior_archive = world.archive
        world.run.update(created_at=iso(-60), updated_at=iso(-35))
        first_attempt_offset = timedelta(minutes=40)
        first_jobs = [dict(job, started_at=(sa.timestamp(job["started_at"]) - first_attempt_offset).isoformat(),
                           completed_at=(sa.timestamp(job["completed_at"]) - first_attempt_offset).isoformat())
                      for job in world.jobs]
        first_job_listing = page("jobs", first_jobs)
        routes = world.routes(jobs=first_job_listing)
        self.assertEqual(world.verify(routes=routes)["result"], "satisfied")

        # A successful single-job rerun supersedes attempt 1 but lacks its deployment jobs.
        world.run.update(run_attempt=2, updated_at=iso(-25))
        routes[f"runs/{RUN_ID}/attempts/2/jobs?per_page=100&page=1"] = page(
            "jobs", [dict(world.job("staging-ingest", -25, started=-30), run_attempt=2)])
        actions = FakeActions(routes)
        self.refused("^missing or ambiguous required staging job$", world.verify_with_actions, actions)
        self.assertFalse(any(call.startswith(f"runs/{RUN_ID}/artifacts?") for call in actions.calls))

        # Re-run all jobs with a fresh report and deployment pins for attempt 3.
        world.run.update(run_attempt=3, updated_at=iso(5))
        rerun_jobs = [dict(job, run_attempt=3) for job in world.jobs]
        pins = {lane: dict(pin, run_attempt="3", deployment_id="20000000" + pin["deployment_id"][8:])
                for lane, pin in private_pins().items()}
        replacement_track = "00000000-0000-4000-8000-000000000002"
        report = ET.tostring(private_report(pins, run_attempt="3", track_id=replacement_track))
        world.receipt = sa.produce(make_env(GITHUB_RUN_ATTEMPT="3"), report, world.policy,
                                   world.contract_bytes, world.manifest, private_pins=pins,
                                   private_track_sha256=PRIVATE_AUDIO_SHA)
        world.set_archive()
        current_artifact = dict(world.artifact, id=ARTIFACT_ID + 1,
                                name=f"staging-admission-{SHA}-{RUN_ID}-3-private-music")
        routes = world.routes(jobs=first_job_listing)
        routes[f"runs/{RUN_ID}/attempts/3/jobs?per_page=100&page=1"] = page("jobs", rerun_jobs)
        routes[f"artifacts/{ARTIFACT_ID}/zip"] = prior_archive
        routes[f"artifacts/{ARTIFACT_ID + 1}/zip"] = world.archive
        listing = artifact_listing(current_artifact["name"])

        routes[listing] = page("artifacts", [current_artifact])
        actions = FakeActions(routes)
        verified = world.verify_with_actions(actions)
        self.assertEqual(verified["result"], "satisfied")
        self.assertEqual(verified["run_attempt"], "3")
        self.assertEqual(verified["deployments"], pins)
        self.assertEqual(verified["private_track"]["track_id"], replacement_track)
        self.assertEqual(verified["coverage"], [{"id": name, "outcome": "passed"} for name in PRIVATE_CASES])
        self.assertNotIn(f"artifacts/{ARTIFACT_ID}/zip", actions.calls)

        routes[listing] = page("artifacts", [prior_artifact])
        actions = FakeActions(routes)
        self.refused("missing or ambiguous attempt-bound receipt", world.verify_with_actions, actions)
        self.assertFalse(any(call.endswith("/zip") for call in actions.calls))


class PolicyTests(Base):
    def assert_installed_policy(self, root):
        policy = sa.parse_json((root / sa.POLICY).read_bytes())
        contract = root / sa.CONTRACT
        if policy["approvals"] == []:
            data = contract.read_bytes() if contract.exists() else b""
            self.refused("unavailable or ambiguous", sa.approved_contract, policy, data)
        else:
            sa.approved_contract(policy, contract.read_bytes())

    def test_enrollment_proposal_requires_every_case_and_distinct_review_references(self):
        spec = importlib.util.spec_from_file_location("prepare_private_enrollment", HERE / "prepare_private_enrollment.py")
        enrollment = importlib.util.module_from_spec(spec)
        with patch.dict(sys.modules, {"staging_admission": sa}):
            spec.loader.exec_module(enrollment)

        sha, run_id, attempt = SHA, str(RUN_ID), "2"
        evidence = [enrollment.HEADING, f"Workflow run `{run_id}`, attempt `2`, build `{sha}`.",
                    enrollment.HEADER, "| --- | --- |"]
        names = sa.PRIVATE_CRITERIA | set(sa.IDENTITY_PHASES) | {"invite-acceptance"}
        evidence.extend(f"| `{name}` | passed |" for name in sorted(names))
        params = dict(sha=sha, run_id=run_id, attempt=attempt, product="product-review:42", qa="qa-review:57")
        contract = (HERE / "product-journey-contract.json").read_bytes()
        policy = enrollment.propose("\n".join(evidence), contract, **params)
        self.assertEqual(sa.approved_contract(policy, contract)["journey"], sa.PRIVATE)
        self.refused("incomplete first-attempt review table", enrollment.propose,
                     "\n".join(evidence[:-1]), contract, **params)
        self.refused("wrong enrollment summary identity", enrollment.propose,
                     "\n".join(evidence), contract, **(params | {"attempt": "1"}))
        self.refused("distinct Product and QA", enrollment.propose,
                     "\n".join(evidence), contract, **(params | {"qa": params["product"]}))

    def test_checked_in_policy_matches_contract(self):
        self.assert_installed_policy(HERE.parent)

    def test_installed_policy_with_fixture_contract(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            policy_path = root / sa.POLICY
            contract_path = root / sa.CONTRACT
            policy_path.parent.mkdir()
            policy_path.write_text(json.dumps(dict(make_policy(), approvals=[])), encoding="utf-8")
            self.assert_installed_policy(root)

            contract_bytes = CONTRACT_BYTES + b"\r\n"
            policy_path.write_text(json.dumps(make_policy(contract_bytes)), encoding="utf-8")
            contract_path.write_bytes(contract_bytes)
            self.assert_installed_policy(root)

            # The JSON is equivalent, but the approved bytes have changed.
            contract_path.write_bytes(CONTRACT_BYTES + b"\n")
            self.refused("unapproved product contract hash", self.assert_installed_policy, root)

    def test_missing_or_ambiguous_approval(self):
        policy = make_policy()
        self.refused("unavailable", sa.approved_contract, dict(policy, approvals=[]), CONTRACT_BYTES)
        self.refused("unavailable", sa.approved_contract,
                     dict(policy, approvals=policy["approvals"] * 2), CONTRACT_BYTES)

    def test_self_enrolled_contract_hash_not_approved(self):
        edited = json.dumps(dict(CONTRACT, criteria=CONTRACT["criteria"][:1] * 1)).encode() + b" "
        self.refused("unapproved product contract hash", sa.approved_contract, make_policy(), edited)

    def test_approval_reference_and_spec_revision(self):
        policy = make_policy()
        del policy["approvals"][0]["qa_approval"]
        self.refused("missing authenticated approval", sa.approved_contract, policy, CONTRACT_BYTES)
        other = json.dumps(dict(CONTRACT, spec_revision="spec-2")).encode()
        self.refused("contract policy mismatch", sa.approved_contract, make_policy(other), other)

    def test_contract_shape(self):
        for criteria, reason in (
            ([], "empty or invalid"),
            ([{"id": "x", "applicable": False, "rationale": " "}], "rationale"),
            ([{"id": "x", "applicable": False, "rationale": "n/a"}], "no applicable"),
            ([{"id": "x", "applicable": True, "evidence": []}], "no executable evidence"),
            (CONTRACT["criteria"][:1] * 2, "invalid or duplicate"),
        ):
            data = json.dumps(dict(CONTRACT, criteria=criteria)).encode()
            self.refused(reason, sa.approved_contract, make_policy(data), data)


class DraftPrivateContractTests(Base):
    CASES = ("invite-acceptance", "upload-to-library", "play", "seek", "queue",
             "anonymous-refused", "unlisted-refused", "revoked-or-expired-refused", "video-off")

    def setUp(self):
        self.contract_bytes = (HERE / "product-journey-contract.json").read_bytes()
        self.policy = make_policy(self.contract_bytes)
        self.policy["approvals"][0]["spec_revision"] = sa.parse_json(self.contract_bytes)["spec_revision"]
        self.contract = sa.approved_contract(self.policy, self.contract_bytes)

    def private_suite(self):
        suite = private_report(private_pins())
        ET.SubElement(suite, "testcase", classname="private-music", name="invite-acceptance", retry="0")
        return suite

    def coverage(self, report):
        rows = sa.junit_evidence(ET.tostring(report), self.contract)[0]
        return {row["id"]: row["outcome"] for row in rows}

    def produce_receipt(self, report):
        return sa.produce(make_env(JOURNEY_GATE=""), ET.tostring(report), self.policy,
                          self.contract_bytes, MANIFEST, private_pins=private_pins(),
                          private_track_sha256=PRIVATE_AUDIO_SHA)

    def raw_playwright_report(self):
        # Playwright 1.65.1 writes the spec filename and outer test title.
        # Nested test.step() names do not become cases.
        spec = HERE.parent / "e2e/private-staging/journey.spec.ts"
        title = "private staging invite serves curated audio and refuses access at cutoff"
        self.assertIn(f"test('{title}',", spec.read_text(encoding="utf-8"))
        root = ET.Element("testsuites", tests="1", failures="0", skipped="0", errors="0")
        suite = ET.SubElement(root, "testsuite", name=spec.name, tests="1")
        ET.SubElement(suite, "testcase", name=title, classname=spec.name, time="0.001")
        return root

    def test_draft_matches_the_fixed_private_report_cases(self):
        self.assertEqual(self.contract["journey"], "private-music")
        self.assertEqual([row["id"] for row in self.contract["criteria"] if not row["applicable"]],
                         ["paid-signup"])
        root = self.raw_playwright_report()
        suite = self.private_suite()
        suite.set("name", "private candidate assertions")
        root.insert(0, suite)
        root.set("tests", str(len(root.findall(".//testcase"))))
        self.assertEqual(self.coverage(root), dict.fromkeys(self.CASES, "passed"))

    def test_each_selector_needs_one_first_attempt_pass(self):
        faults = ("missing", "duplicate", "wrong-class", "wrong-name", "no-retry-field",
                  "retried", "skipped", "failure", "expected-failure", "flakyFailure")
        for name in self.CASES:
            for fault in faults:
                with self.subTest(case=name, fault=fault):
                    suite = self.private_suite()
                    case = suite.find(f"./testcase[@name='{name}']")
                    if fault == "missing":
                        suite.remove(case)
                    elif fault == "duplicate":
                        suite.append(copy.deepcopy(case))
                    elif fault == "wrong-class":
                        case.set("classname", "journey.spec.ts")
                    elif fault == "wrong-name":
                        case.set("name", f"[staging] {name}")
                    elif fault == "no-retry-field":
                        del case.attrib["retry"]
                    elif fault == "retried":
                        case.set("retry", "1")
                    elif fault == "expected-failure":
                        ET.SubElement(ET.SubElement(case, "properties"), "property", name="fail")
                    else:
                        ET.SubElement(case, fault)
                    expected = dict.fromkeys(self.CASES, "passed")
                    expected[name] = "incomplete"
                    self.assertEqual(self.coverage(suite), expected)

    def test_repeated_case_cannot_replace_a_required_case_in_receipt(self):
        suite = self.private_suite()
        expected = dict.fromkeys(self.CASES, "passed")
        receipt = self.produce_receipt(suite)
        self.assertEqual(receipt["result"], "satisfied")
        self.assertEqual(receipt["reasons"], [])
        self.assertEqual({row["id"]: row["outcome"] for row in receipt["coverage"]}, expected)

        # Neither case carries track properties, so only the selector changes.
        suite.find("testcase[@name='queue']").set("name", "seek")
        receipt = self.produce_receipt(suite)
        self.assertEqual(receipt["result"], "incomplete")
        self.assertEqual(receipt["reasons"], ["applicable product evidence incomplete, skipped or failed"])
        expected.update(seek="incomplete", queue="incomplete")
        self.assertEqual({row["id"]: row["outcome"] for row in receipt["coverage"]}, expected)

    def test_deliberate_skip_names_the_incomplete_case_without_its_reason(self):
        suite = self.private_suite()
        seek = suite.find("testcase[@name='seek']")
        reason = "The manual playback check ran out of time."
        ET.SubElement(seek, "skipped", message=reason)

        receipt = self.produce_receipt(suite)
        self.assertEqual(receipt["result"], "incomplete")
        coverage = {row["id"]: row["outcome"] for row in receipt["coverage"]}
        self.assertEqual(coverage, dict.fromkeys(self.CASES, "passed") | {"seek": "incomplete"})
        self.assertNotIn(reason, json.dumps(receipt))

    def test_raw_playwright_pass_cannot_supply_private_cases(self):
        root = self.raw_playwright_report()
        self.refused("private identity cases did not pass exactly once",
                     self.coverage, root)
        suite = ET.SubElement(root, "testsuite", name="private build identities")
        private = self.private_suite()
        for phase in sa.IDENTITY_PHASES:
            suite.append(private.find(f"./testcase[@name='{phase}']"))
        root.set("tests", "3")
        self.assertEqual(self.coverage(root), dict.fromkeys(self.CASES, "incomplete"))


class PrivateEvidenceMapTests(unittest.TestCase):
    def test_offline_map_covers_requested_areas_and_keeps_live_gaps_explicit(self):
        text = (HERE.parent / "docs/ops/private-staging-evidence-map.md").read_text(encoding="utf-8")
        table = text.split("## Synthetic map\n", 1)[1].split("## Build identity boundary\n", 1)[0]
        rows = [line.strip("|").split("|") for line in table.splitlines() if line.startswith("|")]
        areas = [
            ("Encrypted upload", ["private-publication"], []),
            ("Library visibility", ["private-library"], []),
            ("Playback", ["private-play"], ["seek", "queue"]),
            ("Access refusals", ["private-anonymous-refusal", "private-unlisted-refusal",
                                 sa.PRIVATE_CUTOFF_PROOF], []),
        ]
        cases = set()
        proofs = set()
        for row, (area, track_properties, extra_cases) in zip(rows[2:], areas, strict=True):
            with self.subTest(area=area):
                label, properties, mapping, _, _ = row
                self.assertEqual(label.strip(), area)
                self.assertEqual(re.findall(r"`([^`]+)`", properties), track_properties)
                mapped_cases = [sa.PRIVATE_TRACK_PROOFS[proof] for proof in track_properties] + extra_cases
                self.assertEqual(re.findall(r"`([^`]+)`", mapping), mapped_cases)
                cases.update(mapped_cases)
                proofs.update(track_properties)
        self.assertEqual(proofs, sa.PRIVATE_TRACK_PROOFS.keys())
        self.assertEqual(cases, sa.PRIVATE_CRITERIA - {"video-off"})
        for criterion in ("invite-acceptance", "video-off", "paid-signup"):
            self.assertIn(f"`{criterion}`", table)
        self.assertIn(f"`{sa.PRIVATE_TRACK_FILE}`", table)
        for phase in sa.IDENTITY_PHASES:
            self.assertIn(f"`{phase}`", text)
        self.assertIn("Ciphertext-at-rest verification requires protected storage evidence.", rows[2][3])
        self.assertIn("Rank 77c must supply protected proof of encrypted upload", rows[2][4])
        self.assertIn("synthetic test data only", text)
        self.assertIn("`jq`", text)


class ProduceTests(Base):
    def test_positive_receipt_is_satisfied(self):
        receipt = World().receipt
        self.assertEqual((receipt["result"], receipt["reasons"]), ("satisfied", []))
        self.assertEqual(receipt["coverage"], [{"id": "signup", "outcome": "passed"}])

    def test_identity_properties_must_come_from_the_designated_ordinary_cases(self):
        xml = make_junit()
        control = World(xml=xml).receipt
        self.assertEqual((control["result"], control["reasons"]), ("satisfied", []))
        self.assertEqual(control["coverage"], [{"id": "signup", "outcome": "passed"}])

        for phase, (classname, _) in ORDINARY_IDENTITY_CASES.items():
            with self.subTest(phase=phase):
                suite = ET.fromstring(xml)
                source = suite.find(f"testcase[@classname='{classname}']")
                properties = source.find("properties")
                source.remove(properties)
                suite.find("testcase[@name='signup']").append(properties)
                receipt = World(xml=ET.tostring(suite)).receipt
                self.assertEqual((receipt["result"], receipt["reasons"]),
                                 ("incomplete", ["unexpected ordinary identity case"]))

    def test_incomplete_criteria_are_never_satisfied(self):
        for kind in ({"skip": True}, {"fail": True}, {"omit": True}):
            receipt = World(xml=make_junit(**kind)).receipt
            self.assertEqual(receipt["result"], "incomplete", kind)
            self.assertTrue(receipt["reasons"], kind)

    def test_unapproved_policy_never_satisfied(self):
        w = World(policy={"schema": 1, "evaluator": "junit-map-v1", "approvals": []})
        self.assertEqual(w.receipt["result"], "incomplete")

    def test_undeployed_or_unconfigured_api(self):
        for env in ({"API_DEPLOYED": "false"}, {"API_DEPLOYED": ""}, {"API_DEPLOY_OUTCOME": "skipped"},
                    {"API_SOURCE_SHA": OTHER_SHA}, {"API_SOURCE_SHA": ""}):
            self.assertEqual(World(env=env).receipt["result"], "incomplete", env)

    def test_gate_failure_and_identity_disagreement(self):
        self.assertEqual(World(env={"JOURNEY_GATE": "failure"}).receipt["result"], "incomplete")
        self.assertEqual(World(xml=make_junit(final_sha=OTHER_SHA)).receipt["result"], "incomplete")

    def test_receipt_drops_unapproved_annotation_fields_and_raw_diagnostics(self):
        xml = make_junit().replace(b'&quot;phase&quot;', b'&quot;extra&quot;: &quot;private-value&quot;, &quot;phase&quot;')
        receipt = World(xml=xml).receipt
        self.assertEqual(receipt["result"], "satisfied")
        self.assertNotIn("private-value", json.dumps(receipt))
        self.refused("invalid API outcome", sa.produce,
                     make_env(API_DEPLOY_OUTCOME="private-value"), make_junit(), make_policy(),
                     CONTRACT_BYTES, MANIFEST)

    def test_reporter_expected_failures_and_flaky_pass_are_not_product_pass(self):
        # Locked reporter shape: expected failures have a fail property rather
        # than a failure element; includeRetries adds flakyFailure/flakyError.
        for marker in ('<properties><property name="fail" value="known gap"/></properties>',
                       '<flakyFailure message="retry failure"/>', '<flakyError/>', '<rerunFailure/>'):
            xml = make_junit().replace(b'name="signup" />',
                                      b'name="signup">' + marker.encode() + b'</testcase>')
            self.assertNotEqual(xml, make_junit(), "fixture must actually insert the marker")
            with self.subTest(marker=marker):
                self.assertEqual(World(xml=xml).receipt["result"], "incomplete", marker)

    def test_unsafe_junit(self):
        self.refused("unsafe", sa.junit_evidence, b"<!DOCTYPE x><a/>", CONTRACT)
        self.refused("malformed", sa.junit_evidence, b"<a>", CONTRACT)
        self.refused("empty", sa.junit_evidence, b"<testsuite/>", CONTRACT)


class AttemptJobsPaginationTests(Base):
    first = f"runs/{RUN_ID}/attempts/1/jobs?per_page=100&page=1"
    second = f"runs/{RUN_ID}/attempts/1/jobs?per_page=100&page=2"

    def setUp(self):
        self.world = World()
        self.unrelated = [self.world.job(f"unrelated {i}", -10) for i in range(98)]
        self.routes = self.world.routes()

    def test_required_journey_on_second_page(self):
        *deploy, journey = self.world.jobs
        steps = [dict(self.world.step(f"Build task {number}", number),
                      started_at=iso(-12), completed_at=iso(-11)) for number in range(1, 25)]
        first_jobs = deploy + [dict(job, steps=steps) for job in self.unrelated]
        first_page = json.dumps(page("jobs", first_jobs, total=101)).encode()
        self.assertGreater(len(first_page), sa.MAX_JSON)
        self.routes[self.first] = first_page
        self.routes[self.second] = page("jobs", [journey], total=101)
        actions = FakeActions(self.routes)
        self.assertEqual(self.world.verify_with_actions(actions)["result"], "satisfied")
        self.assertEqual([route for route in actions.calls if "/attempts/" in route],
                         [self.first, self.second])

    def test_refuses_unproven_inventory_after_finding_all_required_jobs(self):
        first_jobs = self.world.jobs + self.unrelated[:-1]
        last_job = self.unrelated[-1]
        self.routes[self.first] = page("jobs", first_jobs, total=101)
        for case, payload, reason in (
            ("dropped", None, "unavailable"),
            ("short", page("jobs", [], total=101), "incomplete or exhausted jobs"),
            ("count drift", page("jobs", [last_job], total=102), "incomplete or exhausted jobs"),
            ("overlap", page("jobs", [first_jobs[-1]], total=101), "incomplete or exhausted jobs"),
            ("duplicate required name", page("jobs", [dict(last_job, name=sa.JOURNEY)], total=101),
             "missing or ambiguous required staging job"),
            ("oversized", b" " * (4 * 1024 * 1024 + 1), "response exceeds bounds"),
        ):
            with self.subTest(case=case):
                routes = dict(self.routes)
                if payload is not None:
                    routes[self.second] = payload
                actions = FakeActions(routes)
                self.refused(reason, self.world.verify_with_actions, actions)
                self.assertIn(self.second, actions.calls)
                self.assertNotIn(f"artifacts/{ARTIFACT_ID}/zip", actions.calls)

    def test_refuses_inventory_above_the_page_bound(self):
        self.routes[self.first] = page("jobs", self.world.jobs + self.unrelated[:-1], total=1001)
        actions = FakeActions(self.routes)
        self.refused("incomplete or exhausted jobs", self.world.verify_with_actions, actions)
        self.assertNotIn(self.second, actions.calls)


class CompetingJobsPaginationTests(Base):
    first = "runs/101/jobs?filter=all&per_page=100&page=1"
    second = "runs/101/jobs?filter=all&per_page=100&page=2"

    def setUp(self):
        self.world = World()
        self.world.add_other("skipped")
        latest_attempt = 15
        self.world.runs[-1].update(created_at=iso(-40), updated_at=iso(16), run_attempt=latest_attempt)
        names = ("gate", "staging-web", "staging-api", "staging-mb", "staging-ingest",
                 "staging-stream", "Retire the selected private staging fixture")
        # The latest reruns skipped deployment. With newer attempts on page
        # one, the original attempt's API deployment is only on page two.
        history = []
        for attempt in range(latest_attempt, 0, -1):
            done = attempt if attempt > 1 else -18
            for name in names:
                if (attempt, name) != (1, "staging-api"):
                    history.append(dict(self.world.job(name, done, started=done - 1), run_id=101,
                                        head_sha=OTHER_SHA, run_attempt=attempt,
                                        conclusion="success" if name == "gate" else "skipped"))
        self.earlier_api = dict(self.world.job("staging-api", -15, started=-17, steps=[
            self.world.step("Deploy api to staging", 1),
        ]), run_id=101, head_sha=OTHER_SHA)
        self.total = len(history) + 1
        self.first_jobs, self.remaining_jobs = history[:100], history[100:]
        self.routes = self.world.routes()
        self.routes[self.first] = page("jobs", self.first_jobs, total=self.total)

    def test_decisive_deployment_on_second_page(self):
        self.routes[self.second] = page("jobs", self.remaining_jobs + [self.earlier_api], total=self.total)
        actions = FakeActions(self.routes)
        self.assertEqual(self.world.verify_with_actions(actions), self.world.receipt)
        self.assertEqual([route for route in actions.calls if "jobs?filter=all" in route],
                         [self.first, self.second])

        late_api = dict(self.earlier_api, completed_at=iso(-1))
        self.routes[self.second] = page("jobs", self.remaining_jobs + [late_api], total=self.total)
        self.assertWorldRefused(self.world, "intervening staging deployment", routes=self.routes)

    def test_refuses_missing_or_inconsistent_second_page(self):
        for case, payload, reason in (
            ("missing", None, "unavailable"),
            ("short", page("jobs", self.remaining_jobs, total=self.total), "incomplete or exhausted jobs"),
            ("count drift", page("jobs", self.remaining_jobs + [self.earlier_api], total=self.total + 1),
             "incomplete or exhausted jobs"),
            ("overlap", page("jobs", self.remaining_jobs + [self.first_jobs[-1]], total=self.total),
             "incomplete or exhausted jobs"),
        ):
            with self.subTest(case=case):
                routes = dict(self.routes)
                if payload is not None:
                    routes[self.second] = payload
                actions = FakeActions(routes)
                self.refused(reason, self.world.verify_with_actions, actions)
                self.assertIn(self.second, actions.calls)


class VerifyTests(Base):
    def test_comparison_writer_invalidates_earlier_journey(self):
        world = World()
        comparison = {"id": 800, "workflow_id": COMPARISON_ID, "head_branch": "main", "head_sha": SHA,
                      "event": "workflow_dispatch", "created_at": iso(-240), "updated_at": iso(-1),
                      "status": "completed", "conclusion": "success"}
        world.comparisons.append(comparison)
        self.refused("private staging comparison intervened", world.verify)
        comparison["updated_at"] = iso(-180)
        capture = dict(world.job("Capture staging baseline", -210), run_id=800)
        restore = dict(world.job("Restore staging baseline", -180), run_id=800, conclusion="cancelled")
        world.others[800] = [capture, restore]
        self.refused("private staging comparison restoration unverified", world.verify)
        restore["conclusion"] = "success"
        world.verify()
        earlier = dict(comparison, id=799, updated_at=iso(-230), conclusion="failure")
        world.comparisons.append(earlier)
        world.others[799] = [dict(capture, run_id=799, completed_at=iso(-235))]
        world.verify()
        world.comparisons.remove(earlier)
        comparison.update(status="queued", conclusion=None)
        self.refused("private staging comparison intervened", world.verify)

    def test_positive(self):
        w = World()
        self.assertEqual(w.verify()["result"], "satisfied")

    def test_offline_terminal_main_push_distinguishes_queue_rejection_and_e2e_failure(self):
        world = World()
        receipt = world.verify()
        self.assertEqual((receipt["sha"], receipt["run_id"], receipt["run_attempt"], receipt["result"]),
                         (SHA, str(RUN_ID), "1", "satisfied"))

        run = dict(world.run, conclusion="failure")
        queue_notice = {"annotation_level": "failure",
                        "message": "Queue is full for concurrency group 'deploy-staging-main'"}
        rejected = {"run": run, "jobs": page("jobs", []), "annotations": [queue_notice]}
        jobs = copy.deepcopy(world.jobs)
        jobs[-1]["conclusion"] = "failure"
        jobs[-1]["steps"][0]["conclusion"] = "failure"
        for step in jobs[-1]["steps"][1:]:
            step["conclusion"] = "skipped"
        failed = {"run": run, "jobs": page("jobs", jobs), "annotations": []}

        generic = "::error::Candidate admission refused: missing, unapproved, stale or incoherent evidence\n"

        def assert_diagnosis(raw, expected):
            result = subprocess.run(
                [sys.executable, "-I", str(HERE / "staging_admission.py"), "diagnose-terminal-push", SHA],
                input=raw, capture_output=True, text=True, timeout=10,
            )
            self.assertEqual(result.returncode, 1)
            self.assertEqual(result.stdout, "")
            self.assertEqual(result.stderr, expected)

        for case, evidence, expected in (
            ("queue rejected", rejected,
             f"Staging run {RUN_ID}, attempt 1 was rejected before jobs by the deploy-staging-main queue. "
             "Exact-build qualification is pending. The next eligible automatic staging admission can "
             "provide evidence for the build it runs.\n"),
            ("E2E failed", failed, f"Staging run {RUN_ID}, attempt 1 was admitted, and the full E2E journey failed. "
             "Inspect the journey job and return to candidate qualification.\n"),
            ("no annotation", dict(rejected, annotations=[]), generic),
            ("different annotation", dict(rejected, annotations=[dict(queue_notice, message="synthetic diagnostic")]),
             generic),
            ("different queue", dict(rejected, annotations=[dict(
                queue_notice, message="Queue is full for concurrency group 'deploy-staging-other'",
            )]), generic),
            ("incomplete job list", dict(rejected, jobs=page("jobs", [], total=1)), generic),
            ("different build", dict(rejected, run=dict(run, head_sha=OTHER_SHA)), generic),
            ("manual run", dict(rejected, run=dict(run, event="workflow_dispatch")), generic),
            ("rerun", dict(rejected, run=dict(run, run_attempt=2)), generic),
            ("jobs present", dict(rejected, jobs=page("jobs", world.jobs)), generic),
            ("different job attempt", dict(failed, jobs=page("jobs", [*jobs[:-1], dict(jobs[-1], run_attempt=2)])),
             generic),
            ("missing E2E step", dict(failed, jobs=page("jobs", [*jobs[:-1], dict(jobs[-1], steps=[])])), generic),
            ("successful run", dict(rejected, run=world.run, jobs=page("jobs", world.jobs)), generic),
        ):
            with self.subTest(case=case):
                assert_diagnosis(json.dumps(evidence), expected)
        with self.subTest(case="excessive nesting"):
            assert_diagnosis('{"nested":' + '[' * 10_000 + '0' + ']' * 10_000 + '}', generic)

    def test_positive_ignores_skipped_gate_only_later_run(self):
        w = World()
        w.add_other("skipped")
        self.assertEqual(w.verify()["result"], "satisfied")

    def test_independent_same_sha_runs_use_deployment_history(self):
        other_id = RUN_ID - 1
        other_jobs = f"runs/{other_id}/jobs?filter=all&per_page=100&page=1"
        selected_jobs = f"runs/{RUN_ID}/jobs?filter=all&per_page=100&page=1"
        for api_conclusion, started, completed in (
            (None, None, None), ("skipped", -2.75, -2.25),
            ("success", -2.75, -2.25), ("success", 6, 7),
        ):
            with self.subTest(api_conclusion=api_conclusion, started=started):
                w = World()
                if api_conclusion is not None:
                    # Cover both overlapping evidence and a deploy after the
                    # selected journey releases the workflow lock at minute 5.
                    # Both push SHAs stay fixed.
                    w.runs.append(dict(w.run, id=other_id, created_at=iso(-30), updated_at=iso(completed + 1)))
                    w.others[other_id] = [
                        dict(w.job("staging-web", completed, started=started), id=201,
                             run_id=other_id, conclusion="skipped"),
                        dict(w.job("staging-api", completed, started=started, steps=[
                            w.step(sa.DEPLOY_STEPS["staging-api"], 1, api_conclusion)
                        ]), id=202, run_id=other_id, conclusion=api_conclusion),
                    ]
                actions = FakeActions(w.routes())
                if api_conclusion == "success":
                    self.refused("^known intervening staging deployment; fresh journey required$",
                                 w.verify_with_actions, actions)
                else:
                    self.assertEqual(w.verify_with_actions(actions), w.receipt)
                self.assertNotIn(selected_jobs, actions.calls)
                self.assertEqual(other_jobs in actions.calls, api_conclusion is not None)

    def test_offline_pending_push_distinguishes_job_creation_from_runner_assignment(self):
        # Shapes from Actions run and attempt-jobs captures. All IDs, SHAs,
        # runner names and times are synthetic.
        world = World()
        repository = {"id": REPO_ID, "full_name": "TogetherWeOwn/nntunev2"}
        run = dict(world.run, repository=repository, head_repository=repository)
        uncreated = {"run": dict(run, status="pending", conclusion=None), "jobs": page("jobs", [])}
        for job_id, job in enumerate(world.jobs, start=200):
            job.update(id=job_id, runner_id=300, runner_name="synthetic-runner")
        assigned = world.jobs[-1]
        unassigned = dict(assigned, status="queued", conclusion=None, completed_at=None,
                          runner_id=0, runner_name="", steps=[])
        queued_run = dict(run, status="queued", conclusion=None)
        queued_jobs = [*world.jobs[:-1], unassigned]
        queued = {"run": queued_run, "jobs": page("jobs", queued_jobs)}
        success = {"run": run, "jobs": page("jobs", world.jobs)}
        receipt = world.verify()
        self.assertEqual((receipt["sha"], receipt["run_id"], receipt["run_attempt"], receipt["result"]),
                         (SHA, str(RUN_ID), "1", "satisfied"))
        rejected = {
            "run": dict(run, conclusion="failure"), "jobs": page("jobs", []),
            "annotations": [{"annotation_level": "failure",
                             "message": "Queue is full for concurrency group 'deploy-staging-main'"}],
        }
        failed_journey = dict(assigned, conclusion="failure", steps=[world.step("Run full journey", 1, "failure")])
        failed = {"run": dict(run, conclusion="failure"), "jobs": page("jobs", [*world.jobs[:-1], failed_journey])}
        generic = "::error::Candidate admission refused: missing, unapproved, stale or incoherent evidence\n"
        target = f"Staging run {RUN_ID}, attempt 1"
        api = "/repos/TogetherWeOwn/nntunev2/actions"
        cases = [
            ("no jobs", uncreated, f"{target} was accepted and has no jobs yet. "
             f"Next read: GET {api}/runs/{RUN_ID}/attempts/1/jobs?per_page=100&page=1\n"),
            ("unassigned journey", queued, f"{target} has a queued full-journey job {assigned['id']} "
             f"with no runner assigned. Next read: GET {api}/jobs/{assigned['id']}\n"),
            ("completed success", success, generic),
            ("rejected admission", rejected, generic),
            ("failed journey", failed, generic),
            ("incomplete page", dict(queued, jobs=page("jobs", queued_jobs, total=len(queued_jobs) + 1)), generic),
            ("missing journey", dict(queued, jobs=page("jobs", world.jobs[:-1])), generic),
            ("ambiguous journey", dict(queued, jobs=page("jobs", [*queued_jobs, dict(unassigned, id=203)])), generic),
            ("different run source", dict(uncreated, run=dict(uncreated["run"], head_sha=OTHER_SHA)), generic),
            ("foreign repository", dict(uncreated, run=dict(uncreated["run"], head_repository=world.run["repository"])),
             generic),
        ]
        for field, value in (("run_attempt", 2), ("run_id", RUN_ID + 1), ("head_sha", OTHER_SHA),
                             ("runner_id", 300), ("runner_id", False), ("runner_name", "synthetic-runner"),
                             ("steps", [{"status": "in_progress"}]), ("status", "in_progress"),
                             ("completed_at", iso(0)), ("id", "private\ntext")):
            changed = [*world.jobs[:-1], dict(unassigned, **{field: value})]
            cases.append((field, dict(queued, jobs=page("jobs", changed)), generic))
        for case, evidence, expected in cases:
            with self.subTest(case=case):
                result = subprocess.run(
                    [sys.executable, "-I", str(HERE / "staging_admission.py"), "diagnose-pending-push", SHA],
                    input=json.dumps(evidence), capture_output=True, text=True, timeout=10,
                )
                self.assertEqual(result.stdout, "")
                self.assertEqual(result.stderr, expected)
                self.assertEqual(result.returncode, 1)

    def test_hash_source_and_manifest_mismatch(self):
        w = World()
        self.assertWorldRefused(w, "manifest mismatch", manifest_hash=sa.digest(b"other"))
        self.assertWorldRefused(w, "no candidate", sha=OTHER_SHA)
        for field, value in (("sha", OTHER_SHA), ("repository", "org/other"), ("ref", "refs/heads/x"),
                             ("event", "workflow_dispatch"), ("workflow_sha", OTHER_SHA),
                             ("run_id", "101"), ("run_attempt", "2"), ("contract_sha256", "0" * 64),
                             ("policy_sha256", "0" * 64), ("junit_sha256", "xyz")):
            w = World()
            w.receipt[field] = value
            w.set_archive()
            self.assertWorldRefused(w, ".", )

    def test_tampered_result_and_coverage(self):
        for field, value in (("coverage", []), ("result", "incomplete"), ("reasons", ["x"]),
                             ("legacy_gate", "failure"), ("api", {"job": "staging-api", "deployed": False,
                                                                  "outcome": "", "source_sha": ""})):
            w = World()
            w.receipt[field] = value
            w.set_archive()
            self.assertWorldRefused(w, ".")

    def test_identity_and_time_ordering(self):
        w = World()
        w.receipt["identities"]["build-identity-final"]["web"] = OTHER_SHA
        w.set_archive()
        self.assertWorldRefused(w, "live identities disagree")
        w = World()
        ids = w.receipt["identities"]
        ids["build-identity"]["observed_at"], ids["build-identity-final"]["observed_at"] = (
            ids["build-identity-final"]["observed_at"], ids["build-identity"]["observed_at"])
        w.set_archive()
        self.assertWorldRefused(w, "incoherent evidence ordering")

    def test_journey_timing(self):
        w = World()
        w.jobs[2]["completed_at"] = iso(-4)
        self.assertWorldRefused(w, "journey timing mismatch")
        w = World()
        w.jobs[0]["completed_at"] = iso(-2.5)
        self.assertWorldRefused(w, "preceded candidate deployment")

    def test_foreign_repository_and_manual_workflow(self):
        w = World()
        w.run["head_repository"] = {"full_name": "fork/repo", "id": 8}
        self.assertWorldRefused(w, "foreign repository")
        w = World()
        w.run["repository"]["id"] = 8
        self.assertWorldRefused(w, "foreign repository")
        w = World()
        w.run["event"] = "workflow_dispatch"
        self.assertWorldRefused(w, "no candidate")
        w = World()
        w.workflow["path"] = ".github/workflows/other.yml"
        self.assertWorldRefused(w, "wrong staging workflow")
        w = World()
        w.run["head_branch"] = "topic"
        self.assertWorldRefused(w, "superseded or unsuccessful")
        w = World()
        w.run["conclusion"] = "failure"
        self.assertWorldRefused(w, "superseded or unsuccessful")

    def test_producer_source_drift_refused(self):
        def drift(source):
            raise sa.Refused("relevant producer or trusted policy drift")
        self.assertWorldRefused(World(), "drift", producer_source_ok=drift)

    def test_superseded_and_mixed_attempts(self):
        w = World()
        w.runs = [dict(w.run)]
        w.run["run_attempt"] = 2
        self.assertWorldRefused(w, "superseded or unsuccessful")
        w = World()
        w.runs = [dict(w.run, run_attempt=1)]

        def rerun(route, routes):
            # A rerun appears after the artifact download.
            if route == f"artifacts/{ARTIFACT_ID}/zip":
                routes[f"runs/{RUN_ID}"] = dict(w.run, run_attempt=2)
        self.assertWorldRefused(w, "superseded or unsuccessful", hook=rerun)
        w = World()
        w.jobs[1]["run_attempt"] = 2
        self.assertWorldRefused(w, "required job did not pass")

    def test_later_conflicting_deploy_invalidates(self):
        for status, conclusion in (("completed", "success"), ("in_progress", None)):
            w = World()
            w.add_other(conclusion, status=status, job="staging-web")
            self.assertWorldRefused(w, "intervening staging deployment")

    def test_same_sha_manual_deploy_invalidates_a_push_receipt(self):
        world = World()
        world.add_other("success")
        world.runs[-1].update(event="workflow_dispatch", head_sha=SHA)
        # A preparation or identity dispatch can deploy API without Web.
        world.others[101] = [dict(world.others[101][0], head_sha=SHA)]
        self.assertWorldRefused(world, "intervening staging deployment")

        world.others[101] = []
        self.assertEqual(world.verify(), world.receipt)
        world.runs[-1].update(status="queued", conclusion=None)
        self.assertWorldRefused(world, "missing conflicting staging jobs")

    def test_older_queued_run_can_deploy_late(self):
        w = World()
        w.add_other("success")
        w.runs[1]["created_at"] = iso(-30)
        self.assertWorldRefused(w, "intervening staging deployment")
        w.others[101][0]["completed_at"] = iso(-15)
        self.assertEqual(w.verify()["result"], "satisfied")

    def test_relevant_history_above_search_ceiling(self):
        w = World()
        # Model the observed 1,113 results: 647 in a bounded slice, then 466
        # in the open tail (including the candidate), plus irrelevant lifetime history.
        for start, count, age in ((200, 647, 35), (900, 465, 10), (1400, 125, 100)):
            w.runs.extend(dict(w.run, id=rid, head_sha=OTHER_SHA, created_at=iso(-age * 24 * 60),
                               updated_at=iso(-30)) for rid in range(start, start + count))
        base = f"workflows/{WORKFLOW_ID}/runs?branch=main&event=push"
        cutoff = (sa.timestamp(iso(-3)) - timedelta(days=66)).date()
        old_query = f"{base}&created=%3E%3D{cutoff}&per_page=100&page=1"
        routes = w.routes()
        routes[old_query] = page("workflow_runs", w.runs[:100], total=1113)
        actions = FakeActions(routes)
        self.assertEqual(w.verify_with_actions(actions)["result"], "satisfied")
        self.assertTrue(any("&created=" in route and route.endswith("page=7") for route in actions.calls))
        self.assertTrue(any("&created=%3E%3D" in route and route.endswith("page=5") for route in actions.calls))
        self.assertNotIn(old_query, actions.calls)
        self.assertNotIn(f"{base}&per_page=100&page=1", actions.calls)

    def test_incomplete_relevant_discovery_refuses_without_partial_proof(self):
        w = World()
        w.add_other("success")
        w.runs[1]["created_at"] = iso(-60 * 24 * 60)
        for filter_ in ("&created=%3E%3D", "&status=requested"):
            with self.subTest(filter_=filter_):
                routes = w.routes()
                route = next(r for r in routes if filter_ in r)
                routes[route]["total_count"] = 1000
                actions = FakeActions(routes)
                self.refused("incomplete or exhausted workflow_runs", w.verify_with_actions, actions)
                self.assertFalse(any("jobs?filter=all" in call for call in actions.calls))

    def test_conflict_search_subdivides_saturated_date_windows(self):
        world = World()
        world.add_other("success")
        route = f"workflows/{WORKFLOW_ID}/runs?branch=main&event=push"
        opening = sa.timestamp(world.receipt["identities"]["build-identity"]["observed_at"]).date()
        first = opening - timedelta(days=22)
        today = NOW.date()
        middle = first + timedelta(days=(today - first).days // 2)
        next_day = middle + timedelta(days=1)
        query = lambda value: f"{route}&created={value}&per_page=100&page=1"
        saturated = page("workflow_runs", [dict(world.run, id=rid) for rid in range(200, 300)], total=1469)
        with patch.object(sa, "datetime", wraps=sa.datetime) as clock:
            clock.now.return_value = NOW
            world.others[101][0]["completed_at"] = iso(-30)
            routes = world.routes()
            routes.update({
                query(f"%3E%3D{first}"): saturated,
                query(f"{first}..{middle}"): page("workflow_runs", []),
                query(f"%3E%3D{next_day}"): page("workflow_runs", world.runs),
            })
            self.assertEqual(world.verify(routes=routes)["result"], "satisfied")

            routes["runs/101/jobs?filter=all&per_page=100&page=1"]["jobs"][0]["completed_at"] = iso(4)
            self.assertWorldRefused(world, "intervening staging deployment", routes=routes)

            routes[query(f"{first}..{middle}")] = saturated
            half = first + timedelta(days=(middle - first).days // 2)
            later = half + timedelta(days=1)
            routes[query(f"{first}..{half}")] = page("workflow_runs", [])
            routes[query(f"{later}..{middle}")] = page("workflow_runs", [])
            self.assertWorldRefused(world, "intervening staging deployment", routes=routes)

            actions = FakeActions({query(f"%3E%3D{today}"): saturated})
            self.refused("incomplete or exhausted workflow_runs", list, actions.runs_created(route, today))

    def test_conflict_search_covers_utc_boundaries_and_all_age_pending(self):
        # The local calendar date is Nov 19, but the opening UTC date is Nov 18.
        opening = sa.timestamp("2026-11-19T00:30:00+02:00")
        base = f"workflows/{WORKFLOW_ID}/runs?branch=main&event=push"
        dates = {
            "created=2026-09-13..2026-10-04": ("2026-09-13T00:00:00Z", "2026-10-04T23:59:59Z"),
            "created=2026-10-05..2026-10-26": ("2026-10-05T00:00:00Z", "2026-10-26T23:59:59Z"),
            "created=%3E%3D2026-10-27": ("2026-10-27T00:00:00Z", "2026-11-20T00:00:00Z"),
        }
        row = World().run
        rows = {query: [dict(row, id=2 * ix + offset, created_at=stamp) for offset, stamp in enumerate(stamps)]
                for ix, (query, stamps) in enumerate(dates.items(), 50)}
        statuses = ("queued", "in_progress", "waiting", "pending", "requested")
        rows.update({f"status={status}": [dict(row, id=200 + ix, status=status,
                                              conclusion=None, created_at="2026-01-01T00:00:00Z")]
                     for ix, status in enumerate(statuses)})
        recent = dict(rows["created=%3E%3D2026-10-27"][0], status="queued", conclusion=None)
        rows["created=%3E%3D2026-10-27"][0] = recent
        rows["status=queued"].append(recent)
        routes = {f"{base}&{query}&per_page=100&page=1": page("workflow_runs", batch)
                  for query, batch in rows.items()}
        routes.update({f"{base.replace('event=push', 'event=workflow_dispatch')}&{query}&per_page=100&page=1":
                       page("workflow_runs", []) for query in rows})
        actions = FakeActions(routes)
        self.assertCountEqual(actions.conflicts(str(WORKFLOW_ID), opening),
                              [run for batch in rows.values() for run in batch if run is not recent] + [recent])
        self.assertCountEqual(actions.calls, routes)

        # Valid overlap is deduped, changed attempt metadata and out-of-scope rows are not.
        queued = f"{base}&status=queued&per_page=100&page=1"
        first = f"{base}&created=2026-09-13..2026-10-04&per_page=100&page=1"
        oldest = rows["created=2026-09-13..2026-10-04"][0]
        for route, wrong, reason in (
            (queued, dict(recent, run_attempt=2), "changed during conflict discovery"),
            (queued, dict(recent, status="completed"), "outside requested status"),
            (first, recent, "outside requested creation dates"),
            (first, dict(oldest, created_at="2026-09-12T23:59:59Z"), "outside requested creation dates"),
            (first, dict(oldest, event="workflow_dispatch"), "outside requested workflow scope"),
            (first, dict(oldest, head_branch="other"), "outside requested workflow scope"),
            (first, dict(oldest, workflow_id=WORKFLOW_ID + 1), "outside requested workflow scope"),
        ):
            with self.subTest(reason=reason, wrong=wrong):
                invalid = FakeActions({**routes, route: page("workflow_runs", [wrong])})
                self.refused(reason, invalid.conflicts, str(WORKFLOW_ID), opening)

    def test_conflict_partitions_share_the_actions_network_deadline(self):
        empty = io.BytesIO(json.dumps(page("workflow_runs", [])).encode())
        with patch.object(sa.time, "monotonic", side_effect=[100, 100, 219, 220]):
            actions = sa.Actions(REPO, "synthetic-token")
            with patch.object(actions.opener, "open", return_value=empty) as open_:
                self.refused("time budget exhausted", actions.conflicts, str(WORKFLOW_ID), NOW)
                self.assertEqual(open_.call_count, 1)

    def test_final_actions_response_must_finish_before_deadline(self):
        w = World()
        routes = w.routes()
        now = 100
        candidate_reads = 0

        class FinalResponse(io.BytesIO):
            def read(self, size=-1):
                nonlocal now
                now = 220
                return super().read(size)

        def open_(request, timeout):
            nonlocal candidate_reads
            route = request.full_url.removeprefix(actions.base)
            data = routes[route]
            body = data if isinstance(data, bytes) else json.dumps(data).encode()
            if route == f"runs/{RUN_ID}":
                candidate_reads += 1
                if candidate_reads == 2:
                    return FinalResponse(body)
            return io.BytesIO(body)

        with patch.object(sa.time, "monotonic", side_effect=lambda: now):
            actions = sa.Actions(REPO, "synthetic-token")
            with patch.object(actions.opener, "open", side_effect=open_):
                self.refused("time budget exhausted", w.verify_with_actions, actions)
        self.assertEqual(candidate_reads, 2)

    def test_older_unresolved_run_is_discovered_independently(self):
        w = World()
        w.add_other(None, status="waiting")
        w.runs[1]["created_at"] = iso(-100 * 24 * 60)
        self.assertWorldRefused(w, "intervening staging deployment")

    def test_predeployment_failure_does_not_invalidate(self):
        for lane, deploy in (("staging-web", "Deploy to staging"),
                             ("staging-api", "Deploy api to staging")):
            with self.subTest(lane=lane):
                w = World()
                w.add_other("failure", job=lane)
                w.others[101][0]["steps"] = [w.step("Prerequisite", 1, "failure"),
                                            w.step(deploy, 2, "skipped")]
                self.assertEqual(w.verify()["result"], "satisfied")

    def test_executed_or_uncertain_deployment_invalidates(self):
        for steps in ([], [World.step("Deploy api to staging", 2, "failure")],
                      [World.step("Deploy api to staging", 2)],
                      [World.step("Deploy api to staging", 2, "cancelled")],
                      [World.step("Deploy api to staging", 2, "skipped")],
                      [World.step("Prerequisite", 3, "failure"),
                       World.step("Deploy api to staging", 2, "skipped")]):
            w = World()
            w.add_other("failure")
            w.others[101][0]["steps"] = steps
            self.assertWorldRefused(w, "intervening staging deployment")

    def test_every_unresolved_job_and_missing_conclusion_refuses(self):
        for status in ("queued", "waiting", "pending", "requested", "in_progress", "unknown", None):
            for conclusion in (None, "skipped"):
                with self.subTest(status=status, conclusion=conclusion):
                    w = World()
                    w.add_other(conclusion)
                    w.others[101][0]["status"] = status
                    self.assertWorldRefused(w, "intervening staging deployment")
        w = World()
        w.add_other(None)
        w.others[101][0]["completed_at"] = iso(-30)
        self.assertWorldRefused(w, "intervening staging deployment")

    def test_older_run_retry_requires_complete_deployment_history(self):
        w = World()
        older_id = RUN_ID - 1
        w.runs.append(dict(w.run, id=older_id, head_sha=OTHER_SHA, run_attempt=2,
                           created_at=iso(-60), updated_at=iso(12), conclusion="failure"))
        # The older push left the queue after the candidate journey finished.
        # Only Web was retried. The API job remains in attempt 1's history.
        older_job = {"run_id": older_id, "head_sha": OTHER_SHA, "conclusion": "failure"}
        api = dict(w.job("staging-api", 7, started=6, steps=[
            w.step("Verify actual staging migration schema (read-only)", 8, "failure"),
            w.step("Deploy api to staging", 9, "skipped"),
        ]), **older_job, id=201)
        web = dict(w.job("staging-web", 9, started=8, steps=[
            w.step("Build staging web", 7, "failure"),
            w.step("Deploy to staging", 8, "skipped"),
        ]), **older_job, id=202)
        retry = dict(web, id=203, run_attempt=2, started_at=iso(10), completed_at=iso(11))
        route = f"runs/{older_id}/jobs?filter=all&per_page=100&page=1"
        routes = w.routes()
        routes[route] = page("jobs", [retry, web, api])
        self.assertEqual(w.verify(routes), w.receipt)

        # A failed job can still have finished writing before its cleanup failed.
        late_writer = dict(web, steps=[w.step("Build staging web", 7),
                                       w.step("Deploy to staging", 8),
                                       w.step("Post job cleanup", 20, "failure")])
        routes[route] = page("jobs", [retry, late_writer, api])
        self.assertWorldRefused(w, "intervening staging deployment", routes=routes)

        routes[route] = page("jobs", [retry, api], total=3)
        self.assertWorldRefused(w, "incomplete or exhausted jobs listing", routes=routes)

    def test_pending_rerun_cannot_reuse_historical_lanes(self):
        for status in ("queued", "waiting", "in_progress"):
            with self.subTest(status=status):
                w = World()
                w.add_other("success", status=status)
                w.runs[1]["run_attempt"] = 2
                w.others[101][0].update(status="completed", completed_at=iso(-30))
                w.others[101].append(dict(w.job("gate", -1), run_id=101, head_sha=OTHER_SHA,
                                          status=status, run_attempt=2, conclusion=None))
                self.assertWorldRefused(w, "missing current-attempt conflicting staging jobs")

    def test_current_attempt_terminal_lanes_can_finish_before_other_jobs(self):
        w = World()
        w.add_other("success", status="in_progress")
        w.others[101][0].update(status="completed", completed_at=iso(-30))
        self.assertEqual(w.verify()["result"], "satisfied")

    def test_predeploy_exemption_requires_reviewed_producer(self):
        w = World()
        w.add_other("failure")
        w.others[101][0]["steps"] = [w.step("Prerequisite", 1, "failure"),
                                    w.step("Deploy api to staging", 2, "skipped")]
        def source_ok(source):
            if source != SHA:
                raise sa.Refused("conflicting producer drift")
        self.assertWorldRefused(w, "conflicting producer drift", producer_source_ok=source_ok)

    def test_old_created_rerun_with_recent_mutation_is_discovered(self):
        w = World()
        w.add_other("success")
        w.runs[1].update(created_at=iso(-60 * 24 * 60), run_attempt=2)
        w.others[101][0]["run_attempt"] = 2
        self.assertWorldRefused(w, "intervening staging deployment")

    def test_run_listing_bounds_drift_duplicates_and_response_size(self):
        route = "workflows/5/runs?branch=main&event=push"
        rows = [dict(World().run, id=rid) for rid in range(1, 102)]
        first = route + "&per_page=100&page=1"
        second = route + "&per_page=100&page=2"
        for routes in ({first: page("workflow_runs", rows[:100], total=1000)},
                       {first: page("workflow_runs", rows[:100], total=101)},
                       {first: page("workflow_runs", rows[:100], total=101),
                        second: page("workflow_runs", rows[100:], total=102)},
                       {first: page("workflow_runs", rows[:100], total=101),
                        second: page("workflow_runs", rows[:1], total=101)}):
            self.refused("incomplete or exhausted|unavailable", FakeActions(routes).runs, route)
        self.refused("invalid JSON object", FakeActions({first: []}).runs, route)
        self.refused("invalid workflow_runs row", FakeActions({first: page("workflow_runs", [None])}).runs, route)
        self.refused("response exceeds bounds", FakeActions({first: b" " * (sa.MAX_RUN_PAGE + 1)}).runs, route)

    def test_missing_conflicting_lanes_refuses(self):
        w = World()
        w.add_other("success")
        w.others[101] = [dict(w.job("gate", -1), run_id=101, head_sha=OTHER_SHA)]
        self.assertWorldRefused(w, "missing conflicting staging jobs")

    def test_jobs_missing_duplicate_or_failed(self):
        w = World()
        w.jobs.pop(0)
        self.assertWorldRefused(w, "missing or ambiguous required")
        w = World()
        w.jobs.append(dict(w.jobs[1], id=100))
        self.assertWorldRefused(w, "missing or ambiguous required")
        w = World()
        w.jobs[1]["conclusion"] = "skipped"
        self.assertWorldRefused(w, "required job did not pass")
        w = World()
        w.jobs[0]["head_sha"] = OTHER_SHA
        self.assertWorldRefused(w, "required job did not pass")

    def test_completed_required_journey_requires_success_conclusion(self):
        world = World()
        journey = world.jobs[-1]
        reason = "^required job did not pass in selected attempt$"

        del journey["conclusion"]
        self.assertWorldRefused(world, reason)
        journey["conclusion"] = None
        self.assertWorldRefused(world, reason)

        journey["conclusion"] = "success"
        self.assertEqual(world.verify(), world.receipt)

    def test_step_ordering_and_outcomes(self):
        w = World()
        steps = w.jobs[2]["steps"]
        steps[0]["number"], steps[1]["number"] = 2, 1
        self.assertWorldRefused(w, "steps must succeed in order")
        w = World()
        w.jobs[2]["steps"][1]["conclusion"] = "skipped"
        self.assertWorldRefused(w, "steps must succeed in order")
        w = World()
        w.jobs[2]["steps"].pop()
        self.assertWorldRefused(w, "steps must succeed in order")
        w = World()
        w.jobs[2]["steps"].append(dict(w.jobs[2]["steps"][0], number=9))
        self.assertWorldRefused(w, "steps must succeed in order")

    def test_artifact_lookup_ignores_over_one_page_of_unrelated_artifacts(self):
        w = World()
        unrelated = [dict(w.artifact, id=ARTIFACT_ID + offset, name=f"unrelated-{offset}")
                     for offset in range(1, 102)]
        unfiltered = f"runs/{RUN_ID}/artifacts?per_page=100&page=1"
        routes = w.routes()
        routes[unfiltered] = page("artifacts", unrelated[:100], total=len(unrelated) + 1)
        actions = FakeActions(routes)

        self.assertEqual(w.verify_with_actions(actions)["result"], "satisfied")
        self.assertIn(artifact_listing(w.artifact["name"]), actions.calls)
        self.assertNotIn(unfiltered, actions.calls)

    def test_artifact_missing_duplicate_incomplete_or_wrong_name(self):
        w = World()
        refusal = "missing or ambiguous attempt-bound receipt"
        for rows, total, reason in (
                ([], 0, refusal),
                ([dict(w.artifact, name=w.artifact["name"] + "-other")], 1, refusal),
                ([w.artifact, dict(w.artifact, id=ARTIFACT_ID + 1)], 2, refusal),
                ([w.artifact], 2, "incomplete or exhausted artifacts listing")):
            with self.subTest(total=total, rows=len(rows), reason=reason):
                actions = FakeActions(w.routes(artifacts=page("artifacts", rows, total)))
                self.refused(reason, w.verify_with_actions, actions)
                self.assertFalse(any(call.endswith("/zip") for call in actions.calls))

    def test_artifact_provenance_and_expiry(self):
        for edit in (lambda a: a.update(expired=True),
                     lambda a: a.update(expires_at=iso(-1)),
                     lambda a: a.update(size_in_bytes=0),
                     lambda a: a.update(digest="md5:abc"),
                     lambda a: a["workflow_run"].update(head_sha=OTHER_SHA),
                     lambda a: a["workflow_run"].update(head_repository_id=8),
                     lambda a: a["workflow_run"].update(id=101),
                     lambda a: a["workflow_run"].update(head_branch="topic")):
            w = World()
            edit(w.artifact)
            self.assertWorldRefused(w, "invalid artifact provenance|expired")

    def test_artifact_digest_mismatch(self):
        w = World()
        w.artifact["digest"] = "sha256:" + "0" * 64
        self.assertWorldRefused(w, "content digest mismatch")

    def test_artifact_archive_size_mismatch(self):
        w = World()
        self.assertEqual(w.verify()["result"], "satisfied")
        for difference in (-1, 1):
            with self.subTest(difference=difference):
                w.artifact["size_in_bytes"] = len(w.archive) + difference
                self.assertWorldRefused(w, "artifact archive size mismatch")

    def test_incomplete_listings(self):
        w = World()
        self.assertWorldRefused(w, "incomplete or exhausted jobs",
                                routes=w.routes(jobs=page("jobs", w.jobs, total=101)))
        self.assertWorldRefused(w, "incomplete or exhausted jobs",
                                routes=w.routes(jobs=page("jobs", w.jobs, total=len(w.jobs) + 1)))
        w.runs = w.runs * 1
        routes = w.routes()
        routes[f"workflows/{WORKFLOW_ID}/runs?branch=main&event=push&head_sha={SHA}&per_page=100&page=1"] = page(
            "workflow_runs", w.runs, total=250)
        self.assertWorldRefused(w, "incomplete or exhausted workflow_runs", routes=routes)

    def test_unavailable_evidence(self):
        w = World()
        routes = w.routes()
        del routes[f"runs/{RUN_ID}"]
        self.assertWorldRefused(w, "unavailable", routes=routes)

    def test_approval_absence_refused_even_when_everything_is_green(self):
        w = World()
        self.assertWorldRefused(w, "unavailable or ambiguous",
                                policy={"schema": 1, "evaluator": "junit-map-v1", "approvals": []})


class SourceBindingTests(Base):
    """Exercise main/verify with real Git objects; only Actions/live HTTP are fake."""

    def setUp(self):
        self.init_repo()

    def init_repo(self, initial_branch="fixture"):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.objects = {}
        self.git("init", "--bare", "--quiet", f"--initial-branch={initial_branch}")
        self.assertEqual(self.git("symbolic-ref", "HEAD").decode().strip(),
                         f"refs/heads/{initial_branch}")
        self.contract = json.dumps(dict(CONTRACT, criteria=[{
            "id": "signup", "applicable": True, "evidence": [{
                "classname": "signup.spec.ts", "name": "signup", "outcome": "passed"}]}])).encode()
        self.policy = make_policy(self.contract)
        self.files = {name: ("100644", b"reviewed source") for name in sa.TRUSTED_FILES}
        self.files.update({f"{name}/fixture": ("100644", b"reviewed tree") for name in sa.TRUSTED_TREES})
        self.files.update({
            "e2e/helpers/build-identity-live.ts": ("100644", b"listed identity helper"),
            "e2e/tests/signup.spec.ts": ("100644", b"mapped journey implementation"),
            "e2e/helpers/accounts.ts": ("100644", b"identity dependency"),
            "e2e/helpers/access.ts": ("100644", b"transitive dependency"),
            "e2e/package.json": ("100644", b"reporter runtime"),
            "e2e/package-lock.json": ("100644", b"locked reporter runtime"),
            "e2e/tsconfig.json": ("100644", b"compiler configuration"),
            "e2e/fixtures/bot-contract/grants.json": ("100644", b"evidence fixture"),
            "bin/smoke.mjs": ("100644", b"external executable"),
            "fixtures/cc0/fetch_fixture.py": ("100644", b"external helper"),
            "migrations/manifest.toml": ("100644", MANIFEST),
        })
        self.install_contract(self.contract, self.policy)

    def install_contract(self, contract, policy):
        self.contract, self.policy = contract, policy
        for name, data in ((sa.POLICY, json.dumps(policy).encode()), (sa.CONTRACT, contract)):
            self.files[name] = ("100644", data)
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)

    def install_private_contract(self):
        self.install_contract(PRIVATE_CONTRACT_BYTES, make_policy(PRIVATE_CONTRACT_BYTES))
        fixture = sa.PRIVATE_TRACK_FILE
        self.files[fixture] = ("100644", PRIVATE_AUDIO)
        return fixture

    def git(self, *args, data=None):
        env = dict(os.environ, GIT_AUTHOR_NAME="Fixture", GIT_COMMITTER_NAME="Fixture",
                   GIT_AUTHOR_EMAIL="fixture@example.invalid", GIT_COMMITTER_EMAIL="fixture@example.invalid")
        key = (args, data)
        immutable = args[0] in ("hash-object", "mktree")
        if immutable and key in self.objects:
            return self.objects[key]
        result = subprocess.check_output(["git", "-C", str(self.root), *args], input=data,
                                         stderr=subprocess.PIPE, env=env, timeout=15)
        if immutable:
            self.objects[key] = result
        return result

    def commit(self, files, parent=None):
        nested = {}
        for path, value in files.items():
            node = nested
            parts = path.split("/")
            for part in parts[:-1]:
                node = node.setdefault(part, {})
            node[parts[-1]] = value
        def tree(node):
            rows = []
            for name, value in node.items():
                if isinstance(value, dict):
                    mode, kind, oid = "040000", "tree", tree(value)
                else:
                    mode, content = value
                    kind, oid = "blob", self.git("hash-object", "-w", "--stdin", data=content).strip()
                rows.append(f"{mode} {kind} ".encode() + oid + b"\t" + name.encode() + b"\0")
            return self.git("mktree", "-z", data=b"".join(rows)).strip()
        args = ["commit-tree", tree(nested).decode(), "-m", "synthetic source"]
        if parent:
            args.extend(["-p", parent])
        return self.git(*args).decode().strip()

    def test_production_preflights_require_protected_ancestors(self):
        web, arm = (f".github/workflows/{name}.yml" for name in ("deploy-production", "production-feature-arm"))
        sources = {path: ("100644", (HERE.parent / path).read_bytes()) for path in (web, arm)}
        candidate = self.commit(sources)
        dispatch = self.commit(sources, candidate)
        foreign = self.commit(sources, self.commit(self.files))
        changed = self.commit({path: ("100644", b"changed workflow") for path in sources}, candidate)
        gh = self.root / "gh"
        gh.write_text(f"""#!/bin/bash
set -eu
case "$2" in
    "repos/o/r/actions/workflows/ci.yml/runs?branch=main&event=push&head_sha={candidate}")
        printf '{{"workflow_runs":[{{"id":42,"status":"completed","conclusion":"%s"}}]}}\\n' "$CI_RESULT" ;;
    "repos/o/r/actions/runs/42/jobs?per_page=100")
        printf '{{"jobs":[{{"name":"%s","conclusion":"success","head_sha":"%s"}}]}}\\n' "$CI_JOB" "$CI_JOB_SHA" ;;
    *) exit 1 ;;
esac | jq -r "$4"
""")
        gh.chmod(0o755)
        env = dict(PATH=f"{self.root}:{os.environ['PATH']}", GITHUB_OUTPUT=str(self.root / "output"),
                   GITHUB_REPOSITORY="o/r", GITHUB_REF="refs/heads/main", GITHUB_SHA=dispatch,
                   GITHUB_RUN_ATTEMPT="1", TRUSTED_MAIN="true", INPUT_SHA=candidate, DEPLOY_SHA=candidate,
                   DEPLOY_MODE="promote", PRODUCTION_DEPLOY_ENABLED="true", PRODUCTION_APP_PROMOTION_ENABLED="true",
                   PRODUCTION_DOMAIN="nntune.com", PRODUCTION_DOMAIN_DEFAULT="example.invalid", UNPROTECTED_ACCEPTED_SHA="",
                   ENABLED="true", UNPROTECTED_APPROVAL="false", UNPROTECTED_FULFILMENT="false",
                   PHASE="api-disarm", CI_JOB_SHA=candidate, CI_RESULT="success", CI_JOB="ci-ok")
        common = [({}, True), ({"GITHUB_SHA": foreign}, False), ({"GITHUB_SHA": changed}, False),
                  ({"TRUSTED_MAIN": "false"}, False), ({"GITHUB_RUN_ATTEMPT": "2"}, False)]
        for path, anchor, cases in (
            (web, "        id: target\n", [({"INPUT_SHA": dispatch}, True), ({"DEPLOY_MODE": "bootstrap-maintenance"}, False)]),
            (arm, "          GH_TOKEN: ${{ github.token }}\n", [({"PHASE": "app-migrate"}, True), ({"PHASE": "api-arm"}, True),
             ({"PHASE": "ingest-database"}, False), ({"GITHUB_SHA": candidate, "PHASE": "ingest-database"}, True),
             ({"CI_JOB_SHA": dispatch}, False), ({"CI_RESULT": "failure"}, False), ({"CI_JOB": "review"}, False)]),
        ):
            script = sources[path][1].decode().split(anchor, 1)[1].split("        run: |\n", 1)[1].split("\n\n  ", 1)[0]
            for overrides, approved in common + cases:
                with self.subTest(path=path, overrides=overrides):
                    result = subprocess.run(["bash", "-c", textwrap.dedent(script)], cwd=self.root,
                                            env=env | overrides, capture_output=True, timeout=15)
                    self.assertEqual(result.returncode == 0, approved, result.stderr)

    def run_main(self, candidate_files=None, trusted_files=None, current_files=None, private=False,
                 mode="bootstrap-maintenance", world_factory=None, live_error=None, cli_refusal=None, actions_hook=None,
                 command="verify", held_dispatch=False, hold=None):
        candidate = self.commit(candidate_files or self.files)
        trusted = self.commit(trusted_files or self.files, candidate)
        current = self.commit(current_files or trusted_files or self.files, trusted)
        # Model a detached workflow checkout, independent of init.defaultBranch.
        self.git("update-ref", "--no-deref", "HEAD", trusted)
        # Model checkout's full-history fallback: origin/main names the captured
        # dispatch commit, even though the remote branch has already advanced.
        self.git("update-ref", "refs/remotes/origin/main", trusted)
        self.git("update-ref", "refs/heads/main", current)
        self.git("config", "remote.origin.url", str(self.root))
        with patch.dict(globals(), SHA=candidate):
            if world_factory is not None:
                world = world_factory()
            elif private:
                world = PrivateWorld()
            else:
                world = World(policy=self.policy, contract_bytes=self.contract,
                              xml=make_junit(final_sha=candidate).replace(
                                  b'classname="journey"', b'classname="signup.spec.ts"'))
            if held_dispatch:
                world.use_held_dispatch(trusted)
                world.add_other("skipped")
                world.runs.append(dict(world.runs[-1], id=102, conclusion="cancelled"))
                world.others[102] = []
            actions = FakeActions(world.routes(), hook=actions_hook)
        env = make_env(GITHUB_SHA=trusted, DEPLOY_SHA=candidate, GITHUB_EVENT_NAME="workflow_dispatch",
                       GITHUB_REPOSITORY_ID=str(REPO_ID), GITHUB_TOKEN="synthetic-token", DEPLOY_MODE=mode,
                       STAGING_BASE_URL="https://staging.example.invalid", CF_ACCESS_CLIENT_ID="synthetic-id",
                       CF_ACCESS_CLIENT_SECRET="synthetic-secret")
        if held_dispatch:
            env.update(STAGING_RELEASE_RUN_ID=str(RUN_ID), RELEASE_STAGING_HOLD_SHA=candidate if hold is None else hold)
        with patch.object(sa, "ROOT", self.root), patch.dict(sa.os.environ, env, clear=True), \
                patch.object(sa.sys, "argv", ["staging_admission.py", command]), \
                patch.object(sa, "Actions", return_value=actions), \
                patch.object(sa, "current_identity", side_effect=live_error) as live, \
                patch("sys.stdout", new=io.StringIO()) as output:
            if cli_refusal is not None:
                with patch("sys.stderr", new=io.StringIO()) as error, self.assertRaises(SystemExit) as stopped:
                    sa.cli()
                self.assertEqual(stopped.exception.code, 1)
                self.assertEqual(error.getvalue(), f"::error::Candidate admission refused: {cli_refusal}\n")
                self.assertEqual(output.getvalue(), "")
                self.assertFalse(any(call.startswith(f"runs/{RUN_ID}/artifacts?") for call in actions.calls))
                live.assert_not_called()
                return
            with patch.object(sa, "git", wraps=sa.git) as source_git:
                try:
                    sa.main()
                except (sa.Refused, SystemExit):
                    self.assertEqual(output.getvalue(), "")
                    raise
            live.assert_called_once_with(sa.os.environ, candidate)
            source_git.assert_any_call("merge-base", "--is-ancestor", candidate, current)
            trees = (*sa.TRUSTED_TREES, "fixtures/synthetic-flac/private-staging") if private else sa.TRUSTED_TREES
            if not held_dispatch:
                source_git.assert_any_call("ls-tree", "-z", current, "--", *trees, *sa.TRUSTED_FILES)
            source_git.assert_any_call("show", f"{current}:migrations/manifest.toml")
        self.assertEqual(self.git("rev-parse", "HEAD").decode().strip(), trusted)
        self.assertEqual(self.git("rev-parse", "origin/main").decode().strip(), trusted)
        self.assertFalse((self.root / "FETCH_HEAD").exists())
        # The release mode never reads a receipt artifact.
        self.assertEqual(f"artifacts/{ARTIFACT_ID}/zip" in actions.calls, command == "verify")
        return world, output.getvalue().splitlines()

    def test_main_accepts_matching_closure_despite_unrelated_main_movement(self):
        current = dict(self.files, **{"docs/unrelated.md": ("100644", b"unrelated main change")})
        _, lines = self.run_main(current_files=current)
        self.assertEqual(len(lines), 1)
        self.assertIn("not operational acceptance", lines[0])

    def test_private_main_prints_only_verified_candidate_pins(self):
        self.install_private_contract()

        def receipt_with_extra_fields():
            world = PrivateWorld()
            world.receipt["private_diagnostics"] = "synthetic-private-value"
            world.receipt["identities"]["build-identity"]["operator_note"] = "synthetic-private-value"
            world.set_archive()
            return world

        world, lines = self.run_main(private=True, mode="promote", world_factory=receipt_with_extra_fields)
        self.assertEqual(len(lines), 2)
        self.assertIn("not operational acceptance", lines[1])
        self.assertEqual(json.loads(lines[0]), {"verified_private_music_staging": {
            "schema": 1, "sha": world.receipt["sha"], "run_id": str(RUN_ID), "run_attempt": "1",
            "artifact_name": world.artifact["name"], "deployments": world.receipt["deployments"],
            "migration_manifest_sha256": sa.digest(MANIFEST),
            "contract_sha256": sa.digest(PRIVATE_CONTRACT_BYTES),
            "policy_sha256": sa.digest(json.dumps(world.policy, sort_keys=True).encode()),
            "observed_at": {phase: world.receipt["identities"][phase]["observed_at"]
                            for phase in sa.IDENTITY_PHASES},
        }})

    def test_private_staging_receipt_handoff_to_database_admission(self):
        self.install_private_contract()
        world, lines = self.run_main(private=True, mode="promote")
        staging = json.loads(lines[0])["verified_private_music_staging"]
        sha = staging["sha"]
        self.assertEqual((staging["run_id"], staging["run_attempt"]), ("100", "1"))
        self.assertEqual(staging["artifact_name"], world.artifact["name"])
        self.assertEqual(staging["artifact_name"], f"staging-admission-{sha}-100-1-private-music")

        scripts = HERE.parent / ".github/scripts"
        with patch.object(sys, "path", [str(scripts), *sys.path]):
            import database_bootstrap_admission as admission
            import database_bootstrap_baseline as baseline
            import database_bootstrap_setup as setup

        shared = {"version": 2, "host": "fixture.example", "port": 5432, "ca_pem": "synthetic CA",
                  "branch_id": "fixture001", "launch": "launch_fixture", "reader_role": "fixture_reader"}
        setup_bytes = json.dumps(shared | {
            "maintenance": "postgres", "setup_login": "fixture_setup.fixture001", "setup_role": "fixture_setup",
            "owner_role": "fixture_owner", "migrator_role": "fixture_migrator",
        }).encode()
        # These OIDs represent separate setup and reader issuance readbacks.
        baseline_bytes = json.dumps(shared | {"database_oid": 16384, "reader_oid": 16385}).encode()
        with patch.object(setup, "validate_ca"), patch.object(baseline, "validate_ca"):
            self.assertEqual(setup.setup_plan(setup_bytes).launch, "launch_fixture")
            accepted = baseline.baseline_plan(baseline_bytes)
            self.assertEqual((accepted.database_oid, accepted.reader_oid), (16384, 16385))
            with self.assertRaises(ValueError):
                setup.setup_plan(baseline_bytes)
            with self.assertRaises(ValueError):
                baseline.baseline_plan(setup_bytes)

        event = {"inputs": {}}
        now = 1800000000
        for workflow, run_id, plan, other_run, other_plan in (
            (admission.WORKFLOW, "200", setup_bytes, "201", baseline_bytes),
            (baseline.WORKFLOW, "201", baseline_bytes, "200", setup_bytes),
        ):
            with self.subTest(workflow=workflow):
                env = {
                    "GITHUB_REPOSITORY": admission.REPOSITORY,
                    "GITHUB_WORKFLOW_REF": f"{admission.REPOSITORY}/{workflow}@{admission.MAIN}",
                    "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_REF": admission.MAIN,
                    "GITHUB_SHA": sha, "GITHUB_WORKFLOW_SHA": sha, "BOOTSTRAP_SHA": sha,
                    "GITHUB_RUN_ID": run_id, "BOOTSTRAP_RUN_ID": run_id, "GITHUB_RUN_ATTEMPT": "1",
                    "BOOTSTRAP_EXPIRY": str(now + 60), "BOOTSTRAP_PLAN_DIGEST": sa.digest(plan),
                    "BOOTSTRAP_PLAN_B64": base64.b64encode(plan).decode("ascii"),
                }
                self.assertEqual(admission.authorized_plan(env, event, now, workflow=workflow), plan)
                other_workflow = baseline.WORKFLOW if workflow == admission.WORKFLOW else admission.WORKFLOW
                self.assertIsNone(admission.authorized_plan(env, event, now, workflow=other_workflow))
                for overrides in (
                    {"BOOTSTRAP_SHA": "0" * 40},
                    {"GITHUB_RUN_ATTEMPT": "2"},
                    {"BOOTSTRAP_RUN_ID": staging["run_id"]},
                    {"BOOTSTRAP_RUN_ID": other_run},
                    {"BOOTSTRAP_PLAN_DIGEST": sa.digest(other_plan)},
                ):
                    self.assertIsNone(admission.authorized_plan(env | overrides, event, now, workflow=workflow))
                artifact_input = {"inputs": {"staging_receipt": staging["artifact_name"]}}
                self.assertIsNone(admission.authorized_plan(env, artifact_input, now, workflow=workflow))

    def test_private_main_prints_no_pins_on_live_identity_refusal(self):
        self.install_private_contract()
        self.refused("current staging identity drift", self.run_main, private=True, mode="promote",
                     live_error=sa.Refused("current staging identity drift"))

    def test_private_main_prints_no_pins_on_download_digest_mismatch(self):
        self.install_private_contract()

        def different_download():
            world = PrivateWorld()
            # Keep the published digest while matching the repackaged ZIP length so the digest check runs.
            world.archive = make_zip([("staging-admission.json", json.dumps(world.receipt, indent=2))])
            world.artifact["size_in_bytes"] = len(world.archive)
            return world

        self.refused("^artifact content digest mismatch$", self.run_main, private=True, mode="promote",
                     world_factory=different_download)

    def test_private_main_distinguishes_pending_and_failed_required_jobs(self):
        self.install_private_contract()
        _, lines = self.run_main(private=True, mode="promote")
        self.assertEqual(json.loads(lines[0])["verified_private_music_staging"]["run_attempt"], "1")

        def pending():
            world = PrivateWorld()
            world.run.update(status="in_progress", conclusion=None)
            world.jobs[-1].update(status="queued", conclusion=None, started_at=None, completed_at=None)
            return world

        def failed():
            world = pending()
            world.jobs[2].update(conclusion="failure")
            return world

        def completed_failure():
            world = failed()
            world.run.update(status="completed", conclusion="failure")
            world.jobs[-1].update(status="completed", conclusion="skipped", completed_at=iso(5))
            return world

        def incomplete_jobs():
            world = PrivateWorld()
            world.jobs.pop()
            return world

        def mismatched_jobs():
            world = pending()
            world.jobs[-1].update(run_attempt=2)
            return world

        def incoherent_jobs():
            world = pending()
            world.jobs[2]["conclusion"] = None
            return world

        wait = (f"post-deploy private music journey in staging run {RUN_ID}, attempt 1 is pending. "
                "Wait for the attempt to finish, then recheck the evidence.")
        investigate = (f"staging-stream in staging run {RUN_ID}, attempt 1 did not succeed. "
                       "Inspect the job and return to candidate qualification.")
        generic = "missing, unapproved, stale or incoherent evidence"
        for factory, refusal in ((pending, wait), (failed, investigate), (completed_failure, investigate),
                                 (incomplete_jobs, generic), (mismatched_jobs, generic), (incoherent_jobs, generic)):
            with self.subTest(fixture=factory.__name__):
                self.run_main(private=True, mode="promote", world_factory=factory, cli_refusal=refusal)

        for update in ({"run_attempt": 2}, {"status": "completed", "conclusion": "success"}):
            with self.subTest(run_changed_during_jobs_read=update):
                def change_run(route, routes):
                    if route == f"runs/{RUN_ID}/attempts/1/jobs?per_page=100&page=1":
                        run_route = f"runs/{RUN_ID}"
                        routes[run_route] = dict(routes[run_route], **update)

                self.run_main(private=True, mode="promote", world_factory=pending, cli_refusal=generic,
                              actions_hook=change_run)

    def test_private_main_reports_late_build_drift_for_the_selected_attempt(self):
        self.install_private_contract()
        current_identity = sa.current_identity
        origin = "https://staging.example.invalid"
        paths = ("/api/build", "/healthz")

        for drift in (None, "Web", "API"):
            with self.subTest(drift=drift), patch("sys.stderr", new=io.StringIO()) as errors, \
                    patch.object(sa.urllib.request, "build_opener") as opener:
                selected = []

                def readback(env, sha):
                    selected.append(sha)
                    responses = ({"sha": OTHER_SHA if drift == "Web" else sha},
                                 {"ok": True, "build_sha": OTHER_SHA if drift == "API" else sha})
                    bodies = [io.BytesIO(json.dumps(response).encode()) for response in responses]
                    for body in bodies:
                        body.status = 200
                    opener.return_value.open.side_effect = bodies
                    current_identity(env, sha)

                if drift is None:
                    world, lines = self.run_main(private=True, mode="promote", live_error=readback)
                    pins = json.loads(lines[0])["verified_private_music_staging"]
                    self.assertEqual((pins["sha"], pins["run_id"], pins["run_attempt"]),
                                     (selected[0], str(RUN_ID), "1"))
                    self.assertEqual(pins["deployments"], world.receipt["deployments"])
                    self.assertEqual(errors.getvalue(), "")
                else:
                    with self.assertRaises(SystemExit) as refused:
                        self.run_main(private=True, mode="promote", live_error=readback)
                    self.assertEqual(refused.exception.code, 1)
                    message = errors.getvalue()
                    self.assertIn(f"Candidate admission pending for {selected[0]}, "
                                  f"staging run {RUN_ID}, attempt 1.", message)
                    self.assertIn(f"The live {drift} build differs from the selected build.", message)
                    self.assertIn("authorized read-only deployment records to compare the current "
                                  "Web, API and Stream build, version and deployment IDs", message)
                    self.assertNotIn(OTHER_SHA, message)
                self.assertEqual([call.args[0].full_url for call in opener.return_value.open.call_args_list],
                                 [origin + path for path in (paths[:1] if drift == "Web" else paths)])

    def test_private_producer_cli_binds_candidate_audio(self):
        fixture = self.install_private_contract()
        report = self.root / "e2e/private-staging-results/admission.xml"
        report.parent.mkdir(parents=True)
        manifest = self.root / "migrations/manifest.toml"
        manifest.parent.mkdir()
        manifest.write_bytes(MANIFEST)
        for audio, result in ((PRIVATE_AUDIO, "satisfied"), (b"different synthetic input", "incomplete")):
            with self.subTest(result=result):
                candidate = self.commit(dict(self.files, **{fixture: ("100644", audio)}))
                with patch.dict(globals(), SHA=candidate):
                    pins = private_pins()
                    report.write_bytes(ET.tostring(private_report(pins)))
                    env = make_env(PRIVATE_STAGING_DEPLOYMENTS=json.dumps(pins), JOURNEY_GATE="")
                with patch.object(sa, "ROOT", self.root), patch.dict(sa.os.environ, env, clear=True), \
                        patch.object(sa.sys, "argv", ["staging_admission.py", "produce-private"]), \
                        patch("sys.stdout", new=io.StringIO()):
                    sa.main()
                receipt = json.loads((self.root / "staging-admission.json").read_bytes())
                self.assertEqual(receipt["result"], result)
                if result == "satisfied":
                    self.assertEqual(receipt["private_track"]["sha256"], PRIVATE_AUDIO_SHA)
                else:
                    self.assertIn("private track evidence", receipt["reasons"][0])

    def test_private_main_binds_synthetic_audio_tree(self):
        fixture = self.install_private_contract()
        self.run_main(private=True, mode="promote")
        corrected = dict(self.files, **{fixture: ("100644", b"different synthetic input")})
        self.refused("producer.*drift", self.run_main, current_files=corrected, private=True, mode="promote")
        self.refused("private track evidence", self.run_main, candidate_files=corrected,
                     trusted_files=corrected, current_files=corrected, private=True, mode="promote")

    def test_promotion_refuses_missing_approval(self):
        self.install_private_contract()
        self.install_contract(self.contract, dict(self.policy, approvals=[]))
        self.refused("approved product contract unavailable", self.run_main, private=True, mode="promote")

    def test_promotion_refuses_ordinary_and_billing_admission(self):
        # Each substitute independently verifies on its approved ordinary route.
        self.run_main()
        self.refused("requires the approved private-music journey", self.run_main, mode="promote")

        billing = json.dumps(dict(CONTRACT, criteria=[{
            "id": "billing", "applicable": True, "evidence": [{
                "classname": "billing.spec.ts", "name": "checkout", "outcome": "passed"}]}])).encode()
        self.install_contract(billing, make_policy(billing))

        def billing_world():
            xml = make_junit().replace(b'classname="journey" name="signup"',
                                       b'classname="billing.spec.ts" name="checkout"')
            return World(policy=self.policy, contract_bytes=self.contract, xml=xml)

        self.run_main(world_factory=billing_world)
        self.refused("requires the approved private-music journey", self.run_main,
                     mode="promote", world_factory=billing_world)

    def test_promotion_refuses_missing_skipped_or_malformed_private_evidence(self):
        self.install_private_contract()
        _, lines = self.run_main(private=True, mode="promote")
        self.assertIn("verified_private_music_staging", json.loads(lines[0]))

        def without_journey():
            world = PrivateWorld()
            world.jobs.pop()
            return world

        def skipped_journey():
            world = PrivateWorld()
            world.jobs[-1]["conclusion"] = "skipped"
            return world

        def without_private_artifact():
            world = PrivateWorld()
            world.artifact = None
            return world

        def malformed_private_artifact():
            world = PrivateWorld()
            # Keep the successful jobs and a matching archive digest. Only the receipt is invalid.
            world.set_archive(make_zip([("staging-admission.json", '{"schema":')]))
            return world

        for factory, reason in ((without_journey, "missing or ambiguous required staging job"),
                                (skipped_journey, "required job did not pass in selected attempt"),
                                (without_private_artifact, "missing or ambiguous attempt-bound receipt"),
                                (malformed_private_artifact, "malformed JSON")):
            with self.subTest(fixture=factory.__name__):
                self.refused(reason, self.run_main, private=True, mode="promote", world_factory=factory)

    def test_promotion_refuses_receipt_for_other_build_attempt_or_journey(self):
        self.install_private_contract()
        for field, value, reason in (("sha", OTHER_SHA, "receipt source, producer or attempt mismatch"),
                                     ("run_attempt", "2", "receipt source, producer or attempt mismatch"),
                                     ("journey", "billing", "receipt journey mismatch")):
            with self.subTest(field=field):
                def wrong_receipt():
                    world = PrivateWorld()
                    world.receipt[field] = value
                    world.set_archive()
                    return world

                self.refused(reason, self.run_main, private=True, mode="promote", world_factory=wrong_receipt)

    def test_bootstrap_maintenance_refuses_mismatched_candidate_pins_and_missing_approval(self):
        _, lines = self.run_main(mode="bootstrap-maintenance")
        self.assertEqual(len(lines), 1)
        self.assertIn("not operational acceptance", lines[0])

        saved_policy = self.policy
        def green_ordinary_world():
            return World(policy=saved_policy, contract_bytes=self.contract,
                         xml=make_junit(final_sha=SHA).replace(
                             b'classname="journey"', b'classname="signup.spec.ts"'))

        self.install_contract(self.contract, dict(saved_policy, approvals=[]))
        self.refused("approved product contract unavailable", self.run_main,
                     mode="bootstrap-maintenance", world_factory=green_ordinary_world)
        self.install_contract(self.contract, saved_policy)

        def make_world(mutate):
            def factory():
                world = green_ordinary_world()
                mutate(world)
                world.set_archive()
                return world
            return factory

        def mutate_receipt_sha(world):
            world.receipt["sha"] = OTHER_SHA

        def mutate_api_source_sha(world):
            world.receipt["api"]["source_sha"] = OTHER_SHA

        def mutate_closing_web_sha(world):
            world.receipt["identities"]["build-identity-final"]["web"] = OTHER_SHA

        def mutate_manifest_hash(world):
            world.receipt["migration_manifest_sha256"] = "0" * 64

        for label, mutate, reason in (
            ("receipt sha", mutate_receipt_sha, "receipt source, producer or attempt mismatch"),
            ("api source_sha", mutate_api_source_sha, "candidate API not actually deployed from the same source"),
            ("closing live web sha", mutate_closing_web_sha, "opening/closing live identities disagree"),
            ("migration manifest hash", mutate_manifest_hash, "candidate migration manifest mismatch"),
        ):
            with self.subTest(mismatch=label):
                self.refused(reason, self.run_main, mode="bootstrap-maintenance", world_factory=make_world(mutate))

        for surface in ("Web", "API"):
            with self.subTest(live_drift=surface):
                self.refused("current staging identity drift", self.run_main, mode="bootstrap-maintenance",
                             live_error=sa.CurrentStagingBuildDrift(surface))

    def test_verify_release_cli_requires_promote_and_the_live_identity(self):
        release = dict(command="verify-release", world_factory=ReleaseWorld)
        _, lines = self.run_main(mode="promote", **release)
        self.assertEqual(lines, ["release SHA staging deploy, journey and live identity verified "
                                 "(not operational acceptance)"])
        for surface in ("Web", "API"):
            with self.subTest(live_drift=surface):
                self.refused("current staging identity drift", self.run_main, mode="promote",
                             live_error=sa.CurrentStagingBuildDrift(surface), **release)
        self.refused("invalid production admission mode", self.run_main, mode="bootstrap-maintenance", **release)

    def test_held_release_survives_unrelated_worker_merges_and_requires_live_hold(self):
        release = dict(command="verify-release", mode="promote", world_factory=ReleaseWorld, held_dispatch=True)
        self.files.update({name: ("100644", b"reviewed source") for name in sa.RELEASE_PRODUCER_FILES
                           if name not in self.files})
        worker_change = dict(self.files, **{"workers/api/src/lib.rs": ("100644", b"unrelated main change")})
        self.run_main(trusted_files=worker_change, **release)
        self.refused("does not own the staging release hold", self.run_main, hold=OTHER_SHA, **release)
        changed_workflow = dict(self.files, **{sa.WORKFLOW: ("100644", b"changed workflow")})
        self.refused("held staging producer or policy drift", self.run_main, current_files=changed_workflow, **release)

    def test_mail_telemetry_admits_only_the_exact_staged_sha_after_promotion(self):
        workflow = (HERE.parent / ".github/workflows/deploy-production-mail.yml").read_text()
        staging = workflow.split("  staging:\n", 1)[1].split("\n  production:", 1)[0]
        self.assertIn("ref: ${{ inputs.phase == 'publish' && inputs.sha || github.sha }}", staging)
        evidence = staging.split("      - name: Verify exact CI and staging admission\n")[1].split("\n      - ", 1)[0]
        self.assertIn("PHASE: ${{ inputs.phase }}", evidence)
        script = evidence.split("        run: |\n")[1]
        stubs = r"""
git() {
    case "$1" in
        merge-base|diff) ;;
        switch) printf 'git %s\n' "$*" ;;
        *) return 1 ;;
    esac
}
gh() {
    case "$2" in
        */workflows/ci.yml/runs?*) printf '100\n' ;;
        */runs/100/jobs?*) printf '%s\n' "$DEPLOY_SHA" ;;
        *) return 1 ;;
    esac
}
python3() { printf '%s\n' "${DEPLOY_MODE:-}" "$*"; }
"""

        def verify_step(phase):
            return subprocess.run(
                ["bash", "-c", stubs + textwrap.dedent(script)],
                env=dict(os.environ, PHASE=phase, GITHUB_REPOSITORY=REPO,
                         GITHUB_SHA=OTHER_SHA, DEPLOY_SHA=SHA, DEPLOY_MODE=""),
                capture_output=True, text=True, check=True,
            ).stdout.splitlines()

        self.assertEqual(verify_step("publish"), [SHA, "", "-EsB ci/production_smoke_admission.py prepare"])
        prior_promotion = {
            "workflows/deploy-production.yml/runs?branch=main&per_page=100&page=1":
                page("workflow_runs", [{"id": 99, "run_attempt": 1, "conclusion": "success"}]),
            "runs/99/attempts/1/jobs?per_page=100&page=1":
                page("jobs", [{"id": 990, "name": "deploy-production", "conclusion": "success"}]),
        }
        with self.assertRaisesRegex(SmokeAdmissionRefused, "already has a promoted application"):
            smoke_admission.first_launch_only(FakeActions(prior_promotion))

        def after_promotion(route, routes):
            routes.update(prior_promotion)

        def wrong_staging_sha(route, routes):
            after_promotion(route, routes)
            if route == f"runs/{RUN_ID}":
                routes[route] = dict(routes[route], head_sha=OTHER_SHA)

        for phase in ("observability-on", "observability-off", "qualify-refresh", "refresh"):
            with self.subTest(phase=phase):
                self.assertEqual(verify_step(phase), [
                    SHA, "promote", "-I ci/staging_admission.py verify-release", f"git switch --detach {SHA}",
                ])
                release = dict(command="verify-release", mode="promote", world_factory=ReleaseWorld)
                self.run_main(actions_hook=after_promotion, **release)
                self.refused("wrong, superseded or unsuccessful staging attempt", self.run_main,
                             actions_hook=wrong_staging_sha, **release)

    def test_main_source_binding_is_independent_of_initial_branch(self):
        for initial_branch in ("main", "master"):
            with self.subTest(initial_branch=initial_branch):
                self.init_repo(initial_branch)
                unrelated = dict(self.files, **{"docs/unrelated.md": ("100644", b"unrelated main change")})
                self.run_main(current_files=unrelated)
                changed = dict(self.files, **{"e2e/helpers/accounts.ts": ("100644", b"corrected input")})
                self.refused("producer.*drift", self.run_main, trusted_files=changed)
                self.refused("producer.*drift", self.run_main, current_files=changed)
                changed = dict(self.files, **{"migrations/manifest.toml": ("100644", b"new manifest")})
                self.refused("current migration manifest drift", self.run_main, current_files=changed)

    def test_main_refuses_older_executable_evidence_inputs(self):
        for name in ("e2e/tests/signup.spec.ts", "e2e/helpers/accounts.ts", "e2e/helpers/access.ts",
                     "e2e/package.json", "e2e/package-lock.json", "e2e/tsconfig.json",
                     "e2e/fixtures/bot-contract/grants.json", "bin/smoke.mjs",
                     "fixtures/cc0/fetch_fixture.py"):
            with self.subTest(path=name):
                corrected = dict(self.files, **{name: ("100644", b"corrected evidence input")})
                self.refused("producer.*drift", self.run_main, trusted_files=corrected)

    def test_main_refuses_current_main_only_dependency_drift(self):
        corrected = dict(self.files, **{"e2e/helpers/accounts.ts": ("100644", b"current main correction")})
        self.refused("producer.*drift", self.run_main, current_files=corrected)

    def test_main_refuses_current_main_only_policy_revocation(self):
        revoked = dict(self.files, **{sa.POLICY: ("100644", json.dumps(
            dict(self.policy, approvals=[])).encode())})
        self.refused("producer.*drift", self.run_main, current_files=revoked)

    def test_main_refuses_current_main_only_manifest_drift(self):
        changed = dict(self.files, **{"migrations/manifest.toml": ("100644", b"new manifest")})
        self.refused("current migration manifest drift", self.run_main, current_files=changed)

    def test_main_refuses_unavailable_remote_main(self):
        real_git = sa.git
        def unavailable(*args):
            if args[0] == "ls-remote":
                raise sa.Refused("current main unavailable")
            return real_git(*args)
        with patch.object(sa, "git", side_effect=unavailable):
            self.refused("current main unavailable", self.run_main)

    def test_main_refuses_trusted_dispatch_only_dependency_drift(self):
        corrected = dict(self.files, **{"e2e/package-lock.json": ("100644", b"dispatch correction")})
        self.refused("producer.*drift", self.run_main, trusted_files=corrected, current_files=self.files)

    def test_main_refuses_dependency_addition_deletion_and_mode_change(self):
        added = dict(self.files, **{"e2e/helpers/new-dependency.ts": ("100644", b"new dependency")})
        deleted = dict(self.files)
        del deleted["e2e/helpers/accounts.ts"]
        executable = dict(self.files, **{"e2e/helpers/accounts.ts": ("100755", b"identity dependency")})
        symlink = dict(self.files, **{"e2e/helpers/accounts.ts": ("120000", b"access.ts")})
        for changed in (added, deleted, executable, symlink):
            with self.subTest(files=changed):
                self.refused("producer.*drift", self.run_main, trusted_files=changed)

    def test_main_refuses_external_tree_input_drift(self):
        for tree in sa.TRUSTED_TREES:
            with self.subTest(tree=tree):
                changed = dict(self.files, **{f"{tree}/fixture": ("100644", b"corrected external input")})
                self.refused("producer.*drift", self.run_main, trusted_files=changed)

    def test_main_refuses_missing_and_non_tree_dependency_roots(self):
        missing = {path: value for path, value in self.files.items() if not path.startswith("e2e/")}
        symlink = dict(missing, e2e=("120000", b"elsewhere"))
        for changed in (missing, symlink):
            with self.subTest(root=changed.get("e2e")):
                self.refused("missing or unsupported", self.run_main, trusted_files=changed)

    def test_main_existing_identity_helper_drift_negative_control(self):
        changed = dict(self.files, **{"e2e/helpers/build-identity-live.ts": ("100644", b"correction")})
        self.refused("producer.*drift", self.run_main, trusted_files=changed)


class CurrentMainTests(Base):
    def resolve(self, responses=None, commit=SHA, fail=None):
        responses = iter(responses if responses is not None else [
            f"{SHA}\trefs/heads/main\n".encode()] * 2)
        def command(*args):
            if fail == args[0]:
                raise sa.Refused("current main object unavailable")
            if args[0] == "ls-remote":
                return next(responses)
            if args[0] == "rev-parse":
                return (commit + "\n").encode()
            return b""
        with patch.object(sa, "git", side_effect=command) as git:
            result = sa.current_main(OTHER_SHA)
            git.assert_any_call("fetch", "--no-tags", "--no-write-fetch-head", "--refmap=", "origin", SHA)
            git.assert_any_call("merge-base", "--is-ancestor", OTHER_SHA, SHA)
            return result

    def test_pins_remote_commit(self):
        self.assertEqual(self.resolve(), SHA)

    def test_refuses_missing_malformed_ambiguous_or_foreign_ref(self):
        for result in (b"", b"not-a-sha\trefs/heads/main\n", f"{SHA}\trefs/heads/other\n".encode(),
                       f"{SHA}\trefs/heads/main\n{OTHER_SHA}\trefs/heads/main\n".encode()):
            with self.subTest(response=result):
                self.refused("incoherent current main", self.resolve, [result])

    def test_refuses_main_movement_during_fetch(self):
        self.refused("main moved", self.resolve, [f"{sha}\trefs/heads/main\n".encode()
                                                  for sha in (SHA, OTHER_SHA)])

    def test_refuses_noncommit_or_mismatched_object(self):
        self.refused("not the resolved commit", self.resolve, commit=OTHER_SHA)
        self.refused("object unavailable", self.resolve, fail="rev-parse")

    def test_refuses_network_or_fetch_failure(self):
        for command in ("ls-remote", "fetch"):
            with self.subTest(command=command):
                self.refused("object unavailable", self.resolve, fail=command)

    def test_refuses_dispatch_not_ancestor_of_current_main(self):
        self.refused("object unavailable", self.resolve, fail="merge-base")

    def test_fetches_missing_remote_commit_without_changing_local_refs(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            remote, local = root / "remote.git", root / "local.git"
            def git_at(path, *args, data=None):
                env = dict(os.environ, GIT_AUTHOR_NAME="Fixture", GIT_COMMITTER_NAME="Fixture",
                           GIT_AUTHOR_EMAIL="fixture@example.invalid", GIT_COMMITTER_EMAIL="fixture@example.invalid")
                return subprocess.check_output(["git", "-C", str(path), *args], input=data,
                                               stderr=subprocess.PIPE, env=env, timeout=15)
            for path in (remote, local):
                path.mkdir()
                git_at(path, "init", "--bare", "--quiet", "--initial-branch=fixture")
            tree = git_at(remote, "mktree", data=b"").decode().strip()
            trusted = git_at(remote, "commit-tree", tree, "-m", "dispatch").decode().strip()
            git_at(remote, "update-ref", "refs/heads/main", trusted)
            git_at(local, "config", "remote.origin.url", str(remote))
            git_at(local, "config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*")
            git_at(local, "fetch", "--quiet", "origin")
            git_at(local, "update-ref", "HEAD", trusted)
            before = git_at(local, "show-ref")
            fetch_head = (local / "FETCH_HEAD").read_bytes()
            current = git_at(remote, "commit-tree", tree, "-p", trusted, "-m", "main advanced").decode().strip()
            git_at(remote, "update-ref", "refs/heads/main", current)
            with self.assertRaises(subprocess.CalledProcessError):
                git_at(local, "cat-file", "-e", current)
            with patch.object(sa, "ROOT", local):
                self.assertEqual(sa.current_main(trusted), current)
            self.assertEqual(git_at(local, "cat-file", "-t", current), b"commit\n")
            self.assertEqual(git_at(local, "show-ref"), before)
            self.assertEqual((local / "FETCH_HEAD").read_bytes(), fetch_head)
            self.assertEqual(git_at(local, "rev-parse", "HEAD").decode().strip(), trusted)


class TransportTests(Base):
    def test_archive_redirect_drops_repository_token(self):
        request = urllib.request.Request("https://api.github.com/archive", headers={"Authorization": "Bearer dummy"})
        redirected = sa.ArtifactRedirect().redirect_request(
            request, None, 302, "", {}, "https://storage.example.invalid/signed")
        self.assertIsNone(redirected.get_header("Authorization"))
        self.refused("insecure", sa.ArtifactRedirect().redirect_request,
                     request, None, 302, "", {}, "http://storage.example.invalid/signed")

    def test_identity_never_redirects_access_pair(self):
        self.refused("redirect refused", sa.NoRedirect().redirect_request,
                     None, None, 302, "", {}, "https://login.example.invalid")

    def test_admission_point_reads_both_current_identities(self):
        env = {"STAGING_BASE_URL": "https://staging.example.invalid", "CF_ACCESS_CLIENT_ID": "dummy-id",
               "CF_ACCESS_CLIENT_SECRET": "dummy-secret"}
        class Response:
            status = 200
            def __init__(self, data):
                self.data = data
            def __enter__(self):
                return self
            def __exit__(self, *args):
                return False
            def read(self, limit):
                return json.dumps(self.data).encode()
        with patch.object(sa.urllib.request, "build_opener") as opener:
            opener.return_value.open.side_effect = [Response({"sha": SHA}), Response({"ok": True, "build_sha": SHA})]
            sa.current_identity(env, SHA)
            self.assertEqual(opener.return_value.open.call_count, 2)
            for call in opener.return_value.open.call_args_list:
                self.assertEqual(call.args[0].get_header("User-agent"), "nntune-staging-verifier/1.0")
            opener.return_value.open.side_effect = [
                Response({"sha": SHA}), Response({"ok": True, "build_sha": OTHER_SHA})]
            self.refused("current staging identity drift", sa.current_identity, env, SHA)
            opener.return_value.open.side_effect = [
                Response({"sha": SHA}), Response({"ok": True, "build_sha": "unknown"})]
            self.refused("invalid staging build identity", sa.current_identity, env, SHA)
            for bad_api in ({"build_sha": OTHER_SHA}, {"ok": False, "build_sha": OTHER_SHA},
                            {"ok": 1, "build_sha": OTHER_SHA}, {"ok": True, "build_sha": OTHER_SHA, "extra": True}):
                with self.subTest(api=bad_api):
                    opener.return_value.open.side_effect = [Response({"sha": SHA}), Response(bad_api)]
                    self.refused("invalid API identity shape", sa.current_identity, env, SHA)
            opener.return_value.open.side_effect = [Response({"sha": OTHER_SHA, "extra": True})]
            self.refused("invalid web identity shape", sa.current_identity, env, SHA)
        for origin in ("http://staging.example.invalid", "https://user:pass@staging.example.invalid",
                       "https://staging.example.invalid/?token=x", ""):
            self.refused("invalid staging identity origin", sa.current_identity,
                         dict(env, STAGING_BASE_URL=origin), SHA)
        self.refused("missing staging identity Access pair", sa.current_identity,
                     {"STAGING_BASE_URL": env["STAGING_BASE_URL"]}, SHA)


class WiringTests(Base):
    def test_staging_hold_skips_push_and_admits_only_matching_protected_dispatch(self):
        deploy = (HERE.parent / ".github/workflows/deploy.yml").read_text()
        step = deploy.split("      - name: Check staging release hold\n", 1)[1].split("      - uses:", 1)[0]
        script = textwrap.dedent(step.split("        run: |\n", 1)[1])
        with tempfile.TemporaryDirectory() as tmp:
            output = Path(tmp, "output")
            env = dict(PATH=os.environ["PATH"], GITHUB_OUTPUT=str(output), GITHUB_EVENT_NAME="workflow_dispatch",
                       GITHUB_RUN_ATTEMPT="1", HOLD_SHA=SHA, RELEASE_SHA=SHA, TRUSTED_MAIN="true", RELEASE_ONLY="true",
                       ORDINARY_STAGING="true")
            for overrides, approved, skip in (
                ({}, True, False),
                ({"GITHUB_EVENT_NAME": "push", "RELEASE_SHA": ""}, True, True),
                ({"RELEASE_SHA": OTHER_SHA}, False, False),
                ({"HOLD_SHA": ""}, False, False),
                ({"TRUSTED_MAIN": "false"}, False, False),
                ({"GITHUB_RUN_ATTEMPT": "2"}, False, False),
                ({"ORDINARY_STAGING": "false"}, False, False),
            ):
                with self.subTest(overrides=overrides):
                    output.write_text("")
                    result = subprocess.run(["bash", "-c", script], env=env | overrides, text=True,
                                            capture_output=True, timeout=5)
                    self.assertEqual(result.returncode == 0, approved, result.stdout)
                    self.assertEqual(output.read_text(), "skip=true\n" if skip else "")
                    if skip:
                        self.assertIn(f"::notice::Main push staging skipped while release {SHA}", result.stdout)

    def test_production_companion_render_uses_distinct_targets_and_shared_database_scope(self):
        import production_smoke_config as config
        from staging_admission import Refused

        target = {key: f"measured-{key}" for key in
                  ("job_id", "session_id", "object_id", "generation_id", "map_id", "credential_id")}
        companion_target = {key: f"companion-{key}" for key in target}
        ids = {name: f"{index:032x}" for index, name in enumerate(config.TRIAL_DATABASES, 1)}
        roles = {f"PRIVATE_TRIAL_{name}_DB_ROLE": f"synthetic_{name.lower()}" for name in ids}
        users = {ident: roles[f"PRIVATE_TRIAL_{name}_DB_ROLE"] + ".fixture-branch" for name, ident in ids.items()}
        fixture_uuid = "00000000-0000-4000-8000-000000000001"
        plan = dict(sha="a" * 40, account="b" * 32, scope="c" * 32, expiresAt=1_000,
                    databaseOid=42, hyperdrive=ids, observation="d" * 32 + ":" + "f" * 64,
                    **{name: fixture_uuid for name in ("ENVIRONMENT", "LIBRARY", "S3_CONFIGURATION", "ROOT_VERSION")})
        plan["apiSecrets"] = {key: "synthetic" for key in (*config.PLAY_SECRETS, *config.TRIAL_SECRETS)}
        plan["apiSecrets"] |= roles | {"PRIVATE_TRIAL_UPLOAD_TARGET": json.dumps(target)}
        plan["companionApiSecrets"] = {
            "PRIVATE_TRIAL_UPLOAD_TARGET": json.dumps(companion_target),
            "PRIVATE_TRIAL_UPLOAD_BEARER": "synthetic-companion",
            "PRIVATE_TRIAL_MIRROR_EVIDENCE": "synthetic-companion-evidence",
        }
        plan["streamSecrets"] = {key: "synthetic" for key in (*config.PLAY_SECRETS,
            "PRIVATE_PLAYBACK_S3_ENV_ACCESS_KEY_ID", "PRIVATE_PLAYBACK_S3_ENV_SECRET_ACCESS_KEY")}
        app_keys = {"SESSION_SECRET_BASE64": b"\xfb" * 32, "VAULT_KEK_BASE64": b"\xff" * 32}
        env = dict(DEPLOY_SHA=plan["sha"], CLOUDFLARE_ACCOUNT_ID=plan["account"], CLOUDFLARE_API_TOKEN="synthetic",
                   PRODUCTION_API_HYPERDRIVE_ID="e" * 32, PRODUCTION_DB_CA_CERTIFICATE_ID="fixture-ca",
                   PRODUCTION_DB_HOST="synthetic.psdb.cloud", PRODUCTION_DB_RUNTIME_LOGIN="runtime.fixture-branch",
                   PRODUCTION_INVITES_REQUIRED="true", PRODUCTION_SUBSONIC_ENABLED="false",
                   EMAIL_API_KEY="synthetic", EMAIL_WEBHOOK_URL="https://example.invalid/send",
                   **{key: base64.b64encode(value).decode() for key, value in app_keys.items()})

        def hyperdrive(request, timeout):
            ident = request.full_url.rsplit("/", 1)[1]
            row = {"id": ident, "origin": {"database": "nntunev2_production_smoke", "port": 5432,
                   "host": "synthetic.psdb.cloud", "user": users[ident]}, "caching": {"disabled": True},
                   "mtls": {"sslmode": "verify-full", "ca_certificate_id": "fixture-ca"}}
            return io.BytesIO(json.dumps({"result": row}).encode())

        with tempfile.TemporaryDirectory() as output, patch.object(config.time, "time", return_value=100), \
                patch.object(config.urllib.request, "urlopen", side_effect=hyperdrive):
            env |= {"RUNNER_TEMP": output, "PRODUCTION_SMOKE_PREPARATION": json.dumps(plan)}
            config.main(env)
            load = lambda name: json.loads((Path(output) / f"smoke-{name}.json").read_bytes())
            measured, companion = load("api"), load("api-companion")
            self.assertEqual(companion["hyperdrive"], measured["hyperdrive"])
            self.assertNotIn("PRIVATE_TRIAL_COMPANION_UPLOAD", measured["vars"])
            self.assertEqual(companion["vars"], measured["vars"] | {"PRIVATE_TRIAL_COMPANION_UPLOAD": "true"})
            self.assertEqual(load("api-companion-secrets"), load("api-secrets") | plan["companionApiSecrets"])
            self.assertEqual({key: load("api-secrets")[key] for key in roles}, roles)
            self.assertEqual({key: load("api-secrets")[key] for key in app_keys},
                             {key: base64.urlsafe_b64encode(value).decode().rstrip("=")
                              for key, value in app_keys.items()})
            for login in ("synthetic_app", "synthetic_app.other-branch", "alias.fixture-branch"):
                with self.subTest(origin_login=login), patch.dict(users, {ids["APP"]: login}):
                    with self.assertRaisesRegex(Refused, "Synthetic database scope or TLS differs"):
                        config.main(env)
            with self.assertRaisesRegex(Refused, "Synthetic database scope or TLS differs"):
                config.main(env | {"PRODUCTION_DB_HOST": "other.psdb.cloud"})
            with self.assertRaisesRegex(ValueError, "PRODUCTION_DB_RUNTIME_LOGIN"):
                config.main(env | {"PRODUCTION_DB_RUNTIME_LOGIN": "runtime"})
            plan["companionApiSecrets"]["PRIVATE_TRIAL_UPLOAD_TARGET"] = json.dumps(target)
            with self.assertRaisesRegex(Refused, "Synthetic upload targets overlap"):
                config.main(env | {"PRODUCTION_SMOKE_PREPARATION": json.dumps(plan)})

    def test_production_smoke_enrollment_requires_reviewed_exact_basis_and_source(self):
        import production_smoke_enrollment as smoke
        from staging_admission import Refused

        basis = (smoke.ROOT / smoke.ENROLLMENT).read_bytes()
        contract = (smoke.ROOT / smoke.CONTRACT).read_bytes()
        approval = {"basis_sha256": smoke.digest(basis), "reviewed_sha": SHA, "pr": 100}
        for role, model in (("product", "claude-opus-5-5"), ("qa", "gpt-6.2-sol")):
            approval[role] = {"model": model, "verdict": "approve", "sha": SHA, "reference": f"pr-100-{role}"}
        policy = {"schema": 1, "evaluator": "junit-map-v1", "approvals": [], "production_smoke": approval}
        self.assertEqual(smoke.enrolled_smoke(policy, basis, contract), approval)
        with self.assertRaisesRegex(Refused, "mismatched"):
            smoke.enrolled_smoke(policy, basis + b"\n", contract)
        with self.assertRaisesRegex(Refused, "mismatched"):
            smoke.enrolled_smoke({**policy, "production_smoke": None}, basis, contract)
        with self.assertRaisesRegex(Refused, "reviewer decision"):
            smoke.enrolled_smoke({**policy, "production_smoke": {**approval, "qa": approval["product"]}}, basis, contract)
        changed = json.loads(basis)
        changed["criteria"]["queue"] = {"assertion": "queue-passed", "exclusion": None}
        changed_bytes = json.dumps(changed).encode()
        with self.assertRaisesRegex(Refused, "Unknown production smoke assertion"):
            smoke.enrolled_smoke({**policy, "production_smoke": {**approval, "basis_sha256": smoke.digest(changed_bytes)}},
                                 changed_bytes, contract)
        with patch.object(smoke, "git", side_effect=[b"", (SHA + "\n").encode(), b"ci/staging-admission-policy.json\n"]) as git, \
                patch.object(smoke, "git_file", return_value=b"changed"):
            with self.assertRaisesRegex(Refused, "source drift"):
                smoke.verify_enrollment(policy)
            git.assert_any_call("rev-parse", "FETCH_HEAD^")
        with patch.object(smoke, "git", side_effect=[b"", (OTHER_SHA + "\n").encode()]):
            with self.assertRaisesRegex(Refused, "only its approval commit"):
                smoke.verify_enrollment(policy)

    def test_production_smoke_requires_executed_same_attempt_staging_steps(self):
        import production_smoke_admission as smoke
        from staging_admission import Refused

        test = self
        opening = f"timestamp [build-identity] build identity: web = API = head = {SHA}\n".encode()
        closing = f"timestamp [build-identity-final] build identity: web = API = head = {SHA}\n".encode()

        class FakeStaging:
            def __init__(self, api_outcome, log=opening + closing):
                self.api_outcome = api_outcome
                self.log = log

            def runs(self, _route):
                return [{"id": 5}]

            def attempt_jobs(self, run_id, attempt):
                test.assertEqual((run_id, attempt), ("5", "1"))
                jobs = {
                    "staging-api": [("Deploy api to staging", self.api_outcome), ("Record API deployment outcome", "success")],
                    "staging-web": [("Deploy to staging", "success")],
                    smoke.JOURNEY: [
                        ("Check staging c***figurati***", "success"), ("Run full journey", "success"),
                        ("Enforce journey evidence gate (all-skipped must fail)", "success"),
                    ],
                }
                return [{"id": job_id, "name": name, "head_sha": SHA, "status": "completed", "conclusion": "success",
                         "steps": [{"name": step, "status": "completed", "conclusion": outcome, "number": i}
                                   for i, (step, outcome) in enumerate(steps, 1)]}
                        for job_id, (name, steps) in enumerate(jobs.items(), 1)]

            def read(self, route, limit):
                test.assertEqual((route, limit), ("jobs/3/logs", smoke.MAX_JOURNEY_LOG))
                return self.log

        with patch.object(smoke, "trusted_run"):
            with self.assertRaisesRegex(Refused, "deployment or journey step skipped"):
                smoke.closure_staging(FakeStaging("skipped"), SHA)
            self.assertEqual(smoke.closure_staging(FakeStaging("success"), SHA), "5")
            with self.assertRaisesRegex(Refused, "Staged journey build identity differs"):
                smoke.closure_staging(FakeStaging("success", opening), SHA)

    def test_smoke_refuses_after_a_completed_promotion_even_when_release_failed(self):
        from production_smoke_admission import first_launch_only
        from staging_admission import Refused

        class FailedRelease:
            def runs(_, route):
                self.assertNotIn("status=success", route)
                return [{"id": 5, "run_attempt": 1, "conclusion": "failure"}]

            def attempt_jobs(_, run_id, attempt):
                self.assertEqual((run_id, attempt), ("5", "1"))
                return [{"name": "deploy-production", "conclusion": "success"}]

        with self.assertRaisesRegex(Refused, "already has a promoted application"):
            first_launch_only(FailedRelease())

    def test_production_requires_receipt_in_addition_to_green_jobs(self):
        workflow = (HERE.parent / ".github/workflows/deploy-production.yml").read_text()
        evidence = workflow.split("  staging-evidence:\n", 1)[1].split("\n  deploy-production:", 1)[0]
        self.assertIn("persist-credentials: false", evidence)
        self.assertIn("fetch-depth: 0", evidence)
        self.assertIn("ref: ${{ inputs.production_smoke_run_id != '' && needs.preflight.outputs.sha || github.sha }}", evidence)
        verification = evidence.split("      - name: Verify candidate deployment and accepted journey receipt\n")[1]
        verification = verification.split("      - name:")[0]
        self.assertIn("        if: inputs.mode != 'recover-worker' && inputs.production_smoke_run_id == ''\n",
                      verification)
        # Post-launch promotion adds exact-SHA CI and swaps the receipt for verify-release.
        ci = evidence.split("      - name: Require green CI on the exact promotion SHA\n")[1].split("      - name:")[0]
        self.assertIn("if: inputs.mode == 'promote' && inputs.production_smoke_run_id == ''\n", ci)
        self.assertIn('select(.name == "ci-ok" and .conclusion == "success")', ci)
        script = verification.split("        run: |\n")[1]
        with tempfile.TemporaryDirectory() as tmp:
            stub = Path(tmp) / "python3"
            stub.write_text('#!/bin/sh\necho "$@"\n')
            stub.chmod(0o755)
            for mode, argv in (("promote", "verify-release"), ("bootstrap-maintenance", "verify")):
                done = subprocess.run(["bash", "-c", script.replace("\n          ", "\n").strip()],
                                      env={"PATH": f"{tmp}:/usr/bin:/bin", "DEPLOY_MODE": mode},
                                      capture_output=True, text=True, check=True)
                self.assertEqual(done.stdout, f"-I ci/staging_admission.py {argv}\n")
        self.assertIn("DEPLOY_SHA: ${{ needs.preflight.outputs.sha }}", verification)
        self.assertIn("DEPLOY_MODE: ${{ inputs.mode }}", verification)
        self.assertIn("RELEASE_STAGING_HOLD_SHA: ${{ vars.RELEASE_STAGING_HOLD_SHA }}", verification)
        self.assertIn("STAGING_RELEASE_RUN_ID: ${{ inputs.staging_release_run_id }}", verification)
        self.assertNotIn("continue-on-error", evidence)
        self.assertIn("needs: [preflight, staging-evidence]", workflow)
        self.assertIn("PRODUCTION_DEPLOY_ENABLED", workflow)
        self.assertIn("CF_ACCESS_CLIENT_SECRET: ${{ secrets.CF_ACCESS_CLIENT_SECRET }}", evidence)

    def test_producer_uses_actual_api_outputs_and_attempt_bound_artifact(self):
        workflows = HERE.parent / ".github/workflows"
        deploy = (workflows / "deploy.yml").read_text()
        e2e = (workflows / "e2e-staging.yml").read_text().split("  e2e:\n", 1)[1]
        for key, output in (("api_deployed", "deployed"), ("api_source_sha", "source_sha"),
                            ("api_deploy_outcome", "outcome")):
            self.assertIn(f"{key}: ${{{{ needs.staging-api.outputs.{output} }}}}", deploy)
        self.assertIn("run: python3 -I ci/staging_admission.py produce", e2e)
        self.assertIn("name: staging-admission-${{ github.sha }}-${{ github.run_id }}-${{ github.run_attempt }}", e2e)
        self.assertIn("path: staging-admission.json", e2e)
        self.assertIn("if-no-files-found: error", e2e)
        self.assertIn("JOURNEY_GATE: ${{ steps.journey-gate.outcome }}", e2e)
        self.assertIn("PLAYWRIGHT_JUNIT_INCLUDE_RETRIES: 'true'", e2e)
        self.assertIn("includeRetries: true", (HERE.parent / "e2e/playwright.config.ts").read_text())
        ci = (workflows / "ci.yml").read_text()
        self.assertIn("run: python3 ci/test_staging_admission.py", ci)


class ArchiveTests(Base):
    def test_refuses_ambiguous_member(self):
        archive = make_zip([("staging-admission.json~extra", "{}")])
        self.refused("invalid receipt archive member", sa.read_archive, archive.replace(b"~extra", b"\0extra"))

    def test_refuses_nonregular_and_unsupported_compression_members(self):
        for mode, compression in ((stat.S_IFLNK, zipfile.ZIP_DEFLATED),
                                  (stat.S_IFREG, zipfile.ZIP_BZIP2)):
            with self.subTest(mode=mode, compression=compression):
                entry = zipfile.ZipInfo("staging-admission.json")
                entry.create_system = 3
                entry.external_attr = (mode | 0o644) << 16
                entry.compress_type = compression
                self.refused("invalid receipt archive member", sa.read_archive, make_zip([(entry, "{}")]))

    def test_refuses_inconsistent_uncompressed_size(self):
        archive = bytearray(make_zip([("staging-admission.json", "{}")]))
        central_header = archive.index(b"PK\x01\x02")
        struct.pack_into("<I", archive, central_header + 24, 3)
        self.refused("receipt length mismatch", sa.read_archive, archive)

    def test_refuses_corrupt_deflate_stream(self):
        entry = zipfile.ZipInfo("staging-admission.json")
        entry.compress_type = zipfile.ZIP_DEFLATED
        archive = bytearray(make_zip([(entry, "{}")]))
        archive[30 + len(entry.filename)] |= 0b110  # Reserved DEFLATE block type.
        self.refused("unreadable receipt archive", sa.read_archive, archive)

    def test_refuses_nonfinite_json(self):
        for token in ("NaN", "Infinity", "-Infinity", "1e999"):
            with self.subTest(token=token):
                self.refused("malformed JSON", sa.parse_json, ('{"count":' + token + '}').encode())

    def test_receipt_requires_typed_schema_and_independent_manifest_digest(self):
        receipt = World().receipt
        pins = dict(repo=REPO, sha=SHA, run_id=str(RUN_ID), attempt="1", workflow_sha=SHA,
                    manifest_hash=sa.digest(MANIFEST), policy=make_policy(), contract_bytes=CONTRACT_BYTES)
        for fields in ({"schema": True}, {"schema": 1.0}, {"api": receipt["api"] | {"deployed": 1}}):
            with self.subTest(fields=fields), self.assertRaises(sa.Refused):
                sa.validate_receipt(receipt | fields, **pins)
        del receipt["migration_manifest_sha256"]
        with self.assertRaises(sa.Refused):
            sa.validate_receipt(receipt, **(pins | {"manifest_hash": None}))

    def test_policy_requires_integer_schema_and_object_records(self):
        for fields in ({"schema": True}, {"approvals": [None]}):
            with self.subTest(fields=fields), self.assertRaises(sa.Refused):
                sa.approved_contract(make_policy() | fields, CONTRACT_BYTES)

    def test_invalid_timestamp_offset_cannot_be_normalized_into_evidence(self):
        with self.assertRaises(sa.Refused):
            sa.timestamp("2026-01-01T12:00:00+00:99")

    def test_git_file_refuses_options_before_calling_git(self):
        with patch.object(sa, "git") as git, self.assertRaises(sa.Refused):
            sa.git_file("--format=raw", "migrations/manifest.toml")
        git.assert_not_called()

    def test_valid(self):
        self.assertEqual(sa.read_archive(make_zip([("staging-admission.json", "{}")])), {})

    def test_unsafe_archives(self):
        good = ("staging-admission.json", "{}")
        for archive, reason in (
            (b"", "oversized or absent"),
            (b"not a zip", "unreadable"),
            (make_zip([]), "invalid receipt archive member"),
            (make_zip([good, ("extra.txt", "x")]), "invalid receipt archive member"),
            (make_zip([("../staging-admission.json", "{}")]), "invalid receipt archive member"),
            (make_zip([("nested/staging-admission.json", "{}")]), "invalid receipt archive member"),
            (make_zip([("staging-admission.json/", "")]), "invalid receipt archive member"),
            (make_zip([good]) + b"\0" * sa.MAX_ARCHIVE, "oversized or absent"),
            (make_zip([("staging-admission.json", "x" * (sa.MAX_JSON + 1))]), "invalid receipt archive member"),
            (make_zip([("staging-admission.json", '{"a":1,"a":2}')]), "duplicate JSON field"),
            (make_zip([("staging-admission.json", "not json")]), "malformed JSON"),
        ):
            self.refused(reason, sa.read_archive, archive)

    def test_unsafe_archive_through_verify(self):
        w = World()
        w.set_archive(make_zip([("staging-admission.json", "{}"), ("x", "y")]))
        self.assertWorldRefused(w, "invalid receipt archive member")


class StagingPushReadbackTests(unittest.TestCase):
    SQUASH = "c" * 40
    MANUAL = "e" * 40
    OTHER_WORKFLOW = "f" * 40

    def setUp(self):
        self.world = World()

    def comparison(self, head, status="ahead", *, merge_base=None, ahead=1, behind=0):
        return {"base_commit": {"sha": self.SQUASH},
                "merge_base_commit": {"sha": merge_base or self.SQUASH},
                "status": status, "ahead_by": ahead, "behind_by": behind, "total_commits": ahead,
                "commits": [{"sha": head}] if ahead else []}

    def compare_route(self, head):
        return f"compare/{self.SQUASH}...{head}"

    def snapshot(self):
        run = self.world.run
        queued = dict(run, id=96, run_number=10, head_sha=OTHER_SHA, status="queued", conclusion=None)
        manual = dict(run, id=97, run_number=20, head_sha=self.MANUAL, event="workflow_dispatch")
        other = dict(run, id=98, run_number=21, head_sha=self.OTHER_WORKFLOW,
                     workflow_id=6, path=".github/workflows/check.yml")
        admitted = dict(run, run_number=30)
        # Queue rejection appears as a failed run with no attempt job rows.
        rejected = dict(run, id=99, run_number=25, head_sha=self.SQUASH, conclusion="failure")
        jobs = {}
        for entry in (admitted, manual, other):
            jobs[f"runs/{entry['id']}/attempts/1/jobs"] = page("jobs", [
                dict(job, run_id=entry["id"], head_sha=entry["head_sha"]) for job in self.world.jobs
            ])
        jobs["runs/99/attempts/1/jobs"] = page("jobs", [])
        jobs["runs/96/attempts/1/jobs"] = page("jobs", [dict(
            self.world.jobs[-1], run_id=96, head_sha=OTHER_SHA, status="queued", conclusion=None,
            runner_id=0, completed_at=None, steps=[],
        )])
        return {
            "workflow": self.world.workflow,
            "runs": page("workflow_runs", [rejected, other, admitted, queued, manual]),
            "jobs": jobs,
            "comparisons": {self.compare_route(head): self.comparison(head)
                            for head in (SHA, self.MANUAL, self.OTHER_WORKFLOW)}
                           | {self.compare_route(self.SQUASH): self.comparison(self.SQUASH, "identical", ahead=0),
                              self.compare_route(OTHER_SHA): self.comparison(
                                  OTHER_SHA, "behind", merge_base=OTHER_SHA, ahead=0, behind=2)},
        }

    def readback(self, evidence):
        raw = evidence if isinstance(evidence, bytes) else json.dumps(evidence).encode()
        return subprocess.run(
            [sys.executable, "-E", "-s", "-B", str(HERE / "staging_push_readback.py"),
             self.SQUASH, REPO, str(REPO_ID)], input=raw, capture_output=True, check=False,
        )

    def assert_pending(self, evidence):
        result = self.readback(evidence)
        self.assertEqual((result.returncode, result.stderr, json.loads(result.stdout)),
                         (1, b"", {"status": "pending"}))

    def add_completed_push(self, snapshot, *, run_id, run_number):
        head = "d" * 40
        runs = snapshot["runs"]["workflow_runs"]
        snapshot["runs"] = page("workflow_runs", [*runs, dict(
            self.world.run, id=run_id, run_number=run_number, head_sha=head,
        )])
        snapshot["comparisons"][self.compare_route(head)] = self.comparison(head)
        jobs = [dict(job, run_id=run_id, head_sha=head, started_at=iso(6), completed_at=iso(7))
                for job in self.world.jobs]
        jobs[-1].update(started_at=iso(8), completed_at=iso(10))
        snapshot["jobs"][f"runs/{run_id}/attempts/1/jobs"] = page("jobs", jobs)
        return head, jobs

    def test_nominates_ordinary_descendant_for_exact_attempt_verification(self):
        snapshot = self.snapshot()
        result = self.readback(snapshot)
        self.assertEqual((result.returncode, result.stderr), (0, b""))
        nomination = json.loads(result.stdout)
        self.assertEqual(nomination, {"status": "nominated", "sha": SHA,
                                     "run_id": str(RUN_ID), "run_attempt": "1"})
        receipt = self.world.verify(sha=nomination["sha"])
        self.assertEqual(receipt["result"], "satisfied")
        for key in ("sha", "run_id", "run_attempt"):
            self.assertEqual(receipt[key], nomination[key])

        other_runs = [run for run in snapshot["runs"]["workflow_runs"] if run["id"] != RUN_ID]
        snapshot["runs"] = page("workflow_runs", other_runs)
        self.assert_pending(snapshot)

    def test_most_recent_completed_journey_wins_even_when_creation_order_differs(self):
        for run_id, run_number in ((102, 31), (94, 8)):
            with self.subTest(run_number=run_number):
                snapshot = self.snapshot()
                head, jobs = self.add_completed_push(snapshot, run_id=run_id, run_number=run_number)
                result = self.readback(snapshot)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(json.loads(result.stdout), {"status": "nominated", "sha": head,
                                                             "run_id": str(run_id), "run_attempt": "1"})
                for job, original in zip(jobs, self.world.jobs):
                    job.update(started_at=original["started_at"], completed_at=original["completed_at"])
                self.assert_pending(snapshot)

    def test_completed_skipped_attempt_does_not_mask_qualifying_push(self):
        snapshot = self.snapshot()
        _, jobs = self.add_completed_push(snapshot, run_id=95, run_number=9)
        for job in jobs:
            job.update(conclusion="skipped", started_at=None, completed_at=None, steps=[])
        result = self.readback(snapshot)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout), {"status": "nominated", "sha": SHA,
                                                     "run_id": str(RUN_ID), "run_attempt": "1"})

        jobs[-1]["run_attempt"] = 2
        self.assert_pending(snapshot)

    def test_ancestry_must_be_bound_to_the_selected_push_head(self):
        head_route = self.compare_route(SHA)
        for outcome, comparison in (
            ("behind", self.comparison(SHA, "behind", merge_base=SHA, ahead=0, behind=2)),
            ("diverged", self.comparison(SHA, "diverged", merge_base=OTHER_SHA, behind=2)),
            ("wrong head", self.comparison(OTHER_SHA)),
            ("wrong base", self.comparison(SHA) | {"base_commit": {"sha": OTHER_SHA}}),
            ("wrong merge base", self.comparison(SHA, merge_base=OTHER_SHA)),
            ("partial comparison", self.comparison(SHA, ahead=2)),
            ("malformed intermediate commit", self.comparison(SHA) | {
                "ahead_by": 2, "total_commits": 2, "commits": [None, {"sha": SHA}]}),
            ("duplicate commit", self.comparison(SHA) | {
                "ahead_by": 2, "total_commits": 2, "commits": [{"sha": SHA}, {"sha": SHA}]}),
        ):
            with self.subTest(outcome=outcome):
                snapshot = self.snapshot()
                snapshot["comparisons"][head_route] = comparison
                self.assert_pending(snapshot)

        snapshot = self.snapshot()
        del snapshot["comparisons"][head_route]
        self.assert_pending(snapshot)

        snapshot = self.snapshot()
        admitted = snapshot["runs"]["workflow_runs"][2]
        admitted["head_sha"] = self.SQUASH
        for job in snapshot["jobs"][f"runs/{RUN_ID}/attempts/1/jobs"]["jobs"]:
            job["head_sha"] = self.SQUASH
        result = self.readback(snapshot)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout)["sha"], self.SQUASH)

    def test_successful_job_cannot_complete_before_it_starts(self):
        snapshot = self.snapshot()
        job = snapshot["jobs"][f"runs/{RUN_ID}/attempts/1/jobs"]["jobs"][-1]
        job["started_at"] = iso(6)
        self.assert_pending(snapshot)

    def test_journey_cannot_start_before_either_deploy_finishes(self):
        for index in range(len(sa.DEPLOY_STEPS)):
            with self.subTest(lane=index):
                snapshot = self.snapshot()
                jobs = snapshot["jobs"][f"runs/{RUN_ID}/attempts/1/jobs"]["jobs"]
                jobs[index]["completed_at"] = iso(-8)
                self.assert_pending(snapshot)

    def test_incomplete_or_changed_attempt_evidence_stays_pending(self):
        jobs_route = f"runs/{RUN_ID}/attempts/1/jobs"
        for fault in ("partial runs", "partial jobs", "zero jobs", "other attempt", "other run",
                      "other job SHA", "rerun", "superseded run", "other repository"):
            with self.subTest(fault=fault):
                snapshot = self.snapshot()
                runs, jobs = snapshot["runs"], snapshot["jobs"][jobs_route]
                admitted = runs["workflow_runs"][2]
                if fault == "partial runs":
                    runs["total_count"] += 1
                elif fault == "partial jobs":
                    jobs["total_count"] += 1
                elif fault == "zero jobs":
                    snapshot["jobs"][jobs_route] = page("jobs", [])
                elif fault == "other attempt":
                    jobs["jobs"][-1]["run_attempt"] = 2
                elif fault == "other run":
                    jobs["jobs"][-1]["run_id"] = 101
                elif fault == "other job SHA":
                    jobs["jobs"][-1]["head_sha"] = OTHER_SHA
                elif fault == "rerun":
                    admitted["run_attempt"] = 2
                elif fault == "superseded run":
                    runs["workflow_runs"][0].update(id=101, run_number=31, head_sha=SHA)
                else:
                    admitted["head_repository"] = {"full_name": REPO, "id": REPO_ID + 1}
                self.assert_pending(snapshot)

        self.assert_pending(b'{"runs":{},"runs":{}}')


class ProductionSmokeCandidateTests(unittest.TestCase):
    def test_pinned_dispatch_checkout_does_not_read_live_main(self):
        env = {
            "DEPLOY_SHA": SHA, "GITHUB_SHA": SHA, "GITHUB_WORKFLOW_SHA": SHA,
            "GITHUB_REPOSITORY": smoke_admission.REPO, "GITHUB_REF": "refs/heads/main",
            "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_RUN_ATTEMPT": "1",
        }
        with patch.object(smoke_admission, "git", return_value=(SHA + "\n").encode()) as git:
            self.assertEqual(smoke_admission.verify_dispatch_checkout(env), SHA)
            git.assert_called_once_with("rev-parse", "HEAD")
            for key, value in (("GITHUB_SHA", OTHER_SHA), ("GITHUB_WORKFLOW_SHA", OTHER_SHA),
                               ("GITHUB_RUN_ATTEMPT", "2"), ("GITHUB_EVENT_NAME", "push")):
                with self.subTest(key=key), self.assertRaises(SmokeAdmissionRefused):
                    smoke_admission.verify_dispatch_checkout({**env, key: value})
            advanced = {**env, "GITHUB_SHA": OTHER_SHA, "GITHUB_WORKFLOW_SHA": OTHER_SHA}
            self.assertEqual(smoke_admission.verify_dispatch_checkout(advanced), SHA)
            git.assert_called_with("merge-base", "--is-ancestor", SHA, OTHER_SHA)
            git.side_effect = [(SHA + "\n").encode(), SmokeAdmissionRefused("not on main")]
            with self.assertRaisesRegex(SmokeAdmissionRefused, "not on main"):
                smoke_admission.verify_dispatch_checkout(advanced)
            git.side_effect = None
            git.return_value = (OTHER_SHA + "\n").encode()
            with self.assertRaises(SmokeAdmissionRefused):
                smoke_admission.verify_dispatch_checkout(env)

    def test_smoke_receipt_separates_workflow_run_from_candidate(self):
        run_id, staging_id, dispatch = "13", "11", "e" * 40
        repository = {"full_name": smoke_admission.REPO}
        run = dict(id=13, head_sha=OTHER_SHA, path=smoke_admission.PRODUCER, event="workflow_dispatch",
                   head_branch="main", run_attempt=1, status="completed", conclusion="success",
                   repository=repository, head_repository=repository)
        steps = [{"name": name, "number": index, "status": "completed", "conclusion": "success"}
                 for index, name in enumerate(("Run paired production smoke", "Upload production smoke receipt"), 1)]
        job = dict(id=19, name="Run the authorized production phase", head_sha=OTHER_SHA,
                   conclusion="success", steps=steps)
        deployments = dict.fromkeys(("apiDeployment", "streamDeployment", "apiBaseline", "streamBaseline"),
                                    "a" * 8 + "-aaaa-aaaa-aaaa-" + "a" * 12)
        proof = smoke_admission.receipt(SHA, run_id, staging_id, deployments)
        archive = make_zip([("staging-admission.json", json.dumps(proof))])
        artifact = dict(name=f"production-smoke-{SHA}-{run_id}-1", expired=False, id=22,
                        workflow_run=dict(id=13, head_sha=OTHER_SHA), size_in_bytes=len(archive),
                        digest="sha256:" + smoke_admission.digest(archive))
        actions = FakeActions({
            "runs/13": run, "runs/13/attempts/1/jobs?per_page=100&page=1": page("jobs", [job]),
            f"runs/13/artifacts?name={artifact['name']}&per_page=100&page=1": page("artifacts", [artifact]),
            "artifacts/22/zip": archive,
        })
        with patch.object(smoke_admission, "closure_staging", return_value=staging_id), \
                patch.object(smoke_admission, "git", return_value=b"") as git, \
                patch.object(smoke_admission, "git_file", return_value=b"protected workflow") as git_file:
            smoke_admission.verify_smoke(actions, SHA, run_id, dispatch)
            git.assert_any_call("merge-base", "--is-ancestor", SHA, OTHER_SHA)
            git.assert_any_call("merge-base", "--is-ancestor", OTHER_SHA, dispatch)
            git_file.side_effect = [b"new workflow", b"reviewed workflow"]
            with self.assertRaisesRegex(SmokeAdmissionRefused, "workflow source differs"):
                smoke_admission.verify_smoke(actions, SHA, run_id, dispatch)
            git_file.side_effect = None
            artifact["workflow_run"]["head_sha"] = SHA
            with self.assertRaisesRegex(SmokeAdmissionRefused, "artifact provenance differs"):
                smoke_admission.verify_smoke(actions, SHA, run_id, dispatch)

    def test_both_pinned_staging_journey_identities_are_required(self):
        opening = f"timestamp [build-identity] build identity: web = API = head = {SHA}\n".encode()
        closing = f"timestamp [build-identity-final] build identity: web = API = head = {SHA}\n".encode()
        smoke_admission.verify_journey_identities(opening + closing, SHA)
        for log in (opening, closing, opening + closing.replace(SHA.encode(), OTHER_SHA.encode())):
            with self.subTest(log=log), self.assertRaises(SmokeAdmissionRefused):
                smoke_admission.verify_journey_identities(log, SHA)


class ReleaseWorld(World):
    """Post-launch release: executed deploys and the public journey, no receipt or approval."""

    def __init__(self):
        super().__init__()
        # Discovery is bounded from the earliest candidate deploy start.
        self.receipt["identities"]["build-identity"]["observed_at"] = iso(-15)
        self.artifact = None
        for job, step in zip(self.jobs, sa.DEPLOY_STEPS.values()):
            job["steps"] = [self.step(step, 1)]
        del self.jobs[-1]["steps"][2:]

    def use_held_dispatch(self, source):
        self.run.update(event="workflow_dispatch", head_sha=source, display_title=f"Stage release {SHA}")
        self.jobs.append(self.job("gate", -20, started=-21, steps=[self.step(sa.RELEASE_ADMISSION, 1)]))
        for job in self.jobs:
            job["head_sha"] = source

    def verify(self, routes=None, hook=None, **over):
        unapproved = {"schema": 1, "evaluator": "junit-map-v1", "approvals": []}
        return super().verify(routes, hook, release=True, **{"policy": unapproved, **over})


class ReleaseVerifyTests(Base):
    def test_positive_without_receipt_or_approval(self):
        self.assertIsNone(ReleaseWorld().verify())

    def test_held_dispatch_binds_title_admission_and_jobs_to_attempt(self):
        for reason, mutate in (
            ("staging dispatch does not bind the held SHA", lambda w: w.run.update(display_title=f"Stage release {OTHER_SHA}")),
            ("wrong, superseded or unsuccessful", lambda w: w.run.update(run_attempt=2)),
            ("held staging dispatch was not admitted", lambda w: w.jobs[-1]["steps"][0].update(conclusion="skipped")),
            ("intervening staging deployment", lambda w: w.add_other("success")),
        ):
            with self.subTest(reason=reason):
                world = ReleaseWorld()
                world.use_held_dispatch(OTHER_SHA)
                mutate(world)
                self.assertWorldRefused(world, reason, release_run=str(RUN_ID))

    def test_release_requires_fresh_journey_after_protected_comparison_restoration(self):
        world = ReleaseWorld()
        comparison = dict(world.run, id=800, workflow_id=COMPARISON_ID,
                          event="workflow_dispatch", created_at=iso(-100), updated_at=iso(-60),
                          conclusion="failure")
        world.comparisons.append(comparison)
        world.others[800] = [dict(world.job("Capture staging baseline", -95), run_id=800),
                             dict(world.job("Restore staging baseline", -61), run_id=800,
                                  conclusion="failure")]
        restore = dict(world.run, id=101, event="workflow_dispatch", created_at=iso(-50), updated_at=iso(-30))
        world.runs.append(restore)
        world.others[101] = [
            dict(world.job(lane, -36, started=-48, steps=[world.step(step, 1)]), run_id=101)
            for lane, step in sa.PRIVATE_DEPLOY_STEPS.items()
        ] + [dict(world.job(sa.RESTORE_JOB, -32, started=-35, steps=[world.step(sa.RESTORE_STEP, 1)]), run_id=101)]
        routes = world.routes()
        routes["runs/101"] = restore

        self.assertWorldRefused(world, "private staging comparison restoration unverified", routes=routes)
        self.assertIsNone(world.verify(routes=routes, restoration_run="101"))

        witness = world.others[101][-1]["steps"][0]
        witness["conclusion"] = "skipped"
        self.assertWorldRefused(world, "protected disarmed restoration did not run", routes=routes,
                                restoration_run="101")
        witness["conclusion"] = "success"
        comparison["updated_at"] = iso(-31)
        self.assertWorldRefused(world, "private staging comparison restoration unverified", routes=routes,
                                restoration_run="101")
        comparison["updated_at"] = iso(-60)
        restore["updated_at"] = iso(2)
        self.assertWorldRefused(world, "release staging journey must follow protected restoration", routes=routes,
                                restoration_run="101")

    def test_refusals(self):
        cases = {
            "required staging deploy step": lambda w: w.jobs[1]["steps"][0].update(conclusion="skipped"),
            "journey and evidence gate": lambda w: w.jobs[-1]["steps"].pop(),
            "journey preceded candidate deployment": lambda w: w.jobs[-1].update(started_at=iso(-12)),
            # A later writer (including a rollback) replaced what the journey qualified.
            "intervening staging deployment": lambda w: w.add_other("success"),
        }
        for reason, mutate in cases.items():
            with self.subTest(reason=reason):
                world = ReleaseWorld()
                mutate(world)
                self.assertWorldRefused(world, reason)


if __name__ == "__main__":
    unittest.main()
