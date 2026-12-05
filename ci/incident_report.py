#!/usr/bin/env python3
"""Report trusted completed gates using the first-party keyed incident pattern.

Only API job/step conclusions are public incident evidence: never logs,
artifacts, secrets, triggering-run source, or exception response bodies.
Offline staging timing uses saved Actions run and job metadata. Stdlib only.
"""

import argparse
from collections import Counter
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import re
import sys
import urllib.error
import urllib.request

REPO = "TogetherWeOwn/nntunev2"
WORKFLOWS = {"deploy.yml": {"push", "workflow_dispatch"},
             "e2e-staging.yml": {"push", "schedule", "workflow_dispatch"},
             "deploy-production.yml": {"workflow_dispatch"}}
BAD = {"failure", "cancelled", "timed_out", "action_required", "startup_failure"}
POST_DEPLOY_SMOKE = "post-deploy-e2e / synthetic smoke (health)"
POST_DEPLOY_JOURNEY = "post-deploy-e2e / full journey (signup → library → meter → limits)"
SMOKE_STEP = "Run synthetic smoke"
ACTIVE = {"queued", "in_progress", "waiting", "requested", "pending"}
OUTCOMES = BAD | {"success", "skipped", "neutral", "stale"}
MAX_STAGING_TIMING_INPUT = 2 * 1024 * 1024
MAX_CACHE_BYTES = 8 * 1024 * 1024
RUN_LISTS = {f"/actions/workflows/{name}/runs?branch=main&per_page=100" for name in WORKFLOWS}
RUN_DETAIL = re.compile(r"/actions/runs/[1-9][0-9]*")
COMMENT_FIRST_PAGE = re.compile(r"/issues/[1-9][0-9]*/comments\?per_page=100&page=1")
RUN_FIELDS = ("id", "run_attempt", "head_sha", "path", "head_branch",
              "event", "status", "created_at", "updated_at")
STAGING_PATHS = {".github/workflows/deploy.yml", ".github/workflows/deploy.yml@main"}
# The successful evidence step prevents skipped/unconfigured jobs from closing
# an incident. Keys are job names from the reviewed default-branch workflows.
GATES = {
    "deploy.yml": {
        "gate": None,
        "staging-web": "Deploy to staging",
        "staging-api": "Deploy api to staging",
        "staging-mb": "Deploy mb to staging",
        "staging-ingest": "Deploy ingest to staging",
        POST_DEPLOY_SMOKE: SMOKE_STEP,
        POST_DEPLOY_JOURNEY: "Enforce journey evidence gate (all-skipped must fail)",
    },
    "e2e-staging.yml": {"synthetic smoke (health)": "Run synthetic smoke"},
    "deploy-production.yml": {
        "production-preflight": "Resolve and validate the promotion target",
        "staging-evidence": "Verify candidate deployment and accepted journey receipt",
        "deploy-production": "Verify production serves the promoted build",
        "release / tag-release": "Tag the deployed commit and publish its release",
    },
}


class ReportError(Exception):
    """Fixed-vocabulary errors only; never expose remote response bodies."""


class ResponseTooLarge(ReportError):
    """Only this transport failure permits a smaller comment read."""


class AmbiguousGateEvidence(ReportError):
    """Hold this gate when the required evidence step appears more than once."""


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def run_summary(run):
    repo = run.get("head_repository")
    return {**{key: run.get(key) for key in RUN_FIELDS},
            "head_repository": {"full_name": repo.get("full_name")} if isinstance(repo, dict) else None}


class API:
    def __init__(self, token, cache=None):
        self.token = token
        self.cache = cache or {}
        self.cache_enabled = cache is not None
        self.next_cache = {}
        self.readback = Counter()

    def request(self, method, path, body=None):
        url = ("https://api.github.com/graphql" if path == "/graphql" else
               "https://api.github.com/repos/" + REPO + path)
        conditional = (self.cache_enabled and method == "GET"
                       and (path in RUN_LISTS or RUN_DETAIL.fullmatch(path)))
        cached = self.cache.get(path) if conditional else None
        req = urllib.request.Request(
            url, method=method,
            data=None if body is None else json.dumps(body).encode(),
            headers={"Authorization": "Bearer " + self.token,
                     "Accept": "application/vnd.github+json",
                     "X-GitHub-Api-Version": "2022-11-28",
                     "Content-Type": "application/json",
                     "User-Agent": "nntune-incident-report/1"})
        if cached is not None:
            req.add_header("If-None-Match", cached["etag"])
        self.readback["graphql" if path == "/graphql" else "rest"] += 1
        try:
            with urllib.request.build_opener(NoRedirect()).open(req, timeout=15) as res:
                if COMMENT_FIRST_PAGE.fullmatch(path) and 'rel="next"' in res.headers.get("Link", ""):
                    return None
                etag = res.headers.get("ETag") if conditional else None
                raw = res.read(2 * 1024 * 1024 + 1)
        except urllib.error.HTTPError as exc:
            if exc.code == 304 and cached is not None:
                self.readback["rest_304"] += 1
                self.next_cache[path] = cached
                return cached["data"]
            raise ReportError(f"GitHub {method} refused (HTTP {exc.code})") from None
        except (OSError, ValueError):
            raise ReportError("GitHub transport failed") from None
        if len(raw) > 2 * 1024 * 1024:
            raise ResponseTooLarge("GitHub response exceeded bound")
        try:
            data = json.loads(raw) if raw else None
        except (ValueError, RecursionError):
            raise ReportError("GitHub response malformed") from None
        if etag and isinstance(data, dict):
            # Keep only the public fields this reporter uses.
            if path in RUN_LISTS:
                rows = data.get("workflow_runs")
                if isinstance(rows, list) and all(isinstance(row, dict) for row in rows):
                    self.next_cache[path] = {"etag": etag,
                                             "data": {"workflow_runs": [run_summary(row) for row in rows]}}
            else:
                self.next_cache[path] = {"etag": etag, "data": run_summary(data)}
        return data

    def completed_jobs(self, run):
        run_id, attempt, sha = run["id"], run["run_attempt"], run["head_sha"]
        endpoint = f"/actions/runs/{run_id}/attempts/{attempt}/jobs"
        key = f"{sha}:{endpoint}"
        gates = GATES[run["path"].rsplit("/", 1)[-1]]
        if key in self.cache:
            self.readback["job_cache_hits"] += 1
            jobs = self.cache[key]
        else:
            jobs = []
            for job in self.pages(endpoint, "jobs"):
                if job.get("name") not in gates:
                    continue
                steps = [{key: step.get(key) for key in ("name", "number", "conclusion")}
                         for step in job_steps(job)]
                jobs.append({"name": job["name"], "conclusion": job.get("conclusion"), "steps": steps})
        if self.cache_enabled and cacheable_jobs(jobs, gates):
            self.next_cache[key] = jobs
        return jobs

    def pages(self, path, key=None):
        result, total = [], None
        seen_jobs = set()
        for page in range(1, 11):
            data = self.request("GET", path + ("&" if "?" in path else "?") +
                                f"per_page=100&page={page}")
            rows = data
            if key is not None:
                rows = data.get(key) if isinstance(data, dict) else None
            if not isinstance(rows, list) or len(rows) > 100:
                raise ReportError("GitHub list malformed")
            if key == "jobs":
                count = data.get("total_count")
                if (type(count) is not int or count < 0 or (total is not None and count != total)
                        or len(rows) != min(100, count - len(result))):
                    raise ReportError("GitHub job listing incomplete")
                total = count
                for row in rows:
                    job_id = row.get("id") if isinstance(row, dict) else None
                    if type(job_id) is not int or job_id <= 0 or job_id in seen_jobs:
                        raise ReportError("GitHub job identity malformed or duplicate")
                    seen_jobs.add(job_id)
            result.extend(rows)
            if len(rows) < 100:
                return result
        raise ReportError("GitHub pagination exceeded bound")

    def comment_page(self, number, cursor=None, page_size=100):
        # Cursor pagination avoids an offset into a growing lifetime history.
        data = self.request("POST", "/graphql", {
            "query": """query($number:Int!, $cursor:String, $size:Int!) {
              repository(owner:"TogetherWeOwn", name:"nntunev2") {
                issue(number:$number) { comments(first:$size, after:$cursor) {
                  edges { cursor node { body } }
                  pageInfo { endCursor hasNextPage }
                } }
              }
            }""", "variables": {"number": number, "cursor": cursor, "size": page_size}})
        try:
            if data.get("errors"):
                raise ValueError
            connection = data["data"]["repository"]["issue"]["comments"]
            edges, info = connection["edges"], connection["pageInfo"]
            end, more = info["endCursor"], info["hasNextPage"]
            if (not isinstance(edges, list) or len(edges) > page_size or type(more) is not bool
                    or (end is not None and (not isinstance(end, str) or len(end) > 2048))
                    or any(not isinstance(e["cursor"], str) or not e["cursor"]
                           or len(e["cursor"]) > 2048 or not isinstance(e["node"]["body"], str)
                           for e in edges)
                    or (edges and end != edges[-1]["cursor"])
                    or (more and (not edges or end == cursor))):
                raise ValueError
        except (KeyError, TypeError, ValueError, AttributeError):
            raise ReportError("GitHub comment connection malformed") from None
        return edges, end, more


def trusted(run):
    if not isinstance(run, dict):
        return False
    path, sha = run.get("path"), run.get("head_sha")
    repository, event = run.get("head_repository"), run.get("event")
    if not (isinstance(path, str) and isinstance(sha, str) and isinstance(repository, dict)
            and isinstance(event, str) and all(type(run.get(key)) is int and run[key] > 0
                                               for key in ("id", "run_attempt"))):
        return False
    workflow = path.removeprefix(".github/workflows/")
    return (workflow in WORKFLOWS and run.get("head_branch") == "main"
            and repository.get("full_name") == REPO
            and run.get("status") == "completed"
            and event in WORKFLOWS[workflow]
            and re.fullmatch(r"[0-9a-f]{40}", sha) is not None)


def run_url(run_id, attempt):
    return f"https://github.com/{REPO}/actions/runs/{run_id}/attempts/{attempt}"


def actions_time(value):
    parsed = datetime.fromisoformat(value.replace("Z", "+00:00"))
    if parsed.tzinfo is None:
        raise ValueError
    return parsed


def staging_timing(evidence):
    """Summarize the observed job span of one automatic staging attempt."""
    try:
        run, listing = evidence["run"], evidence["jobs"]
        run_id, attempt, sha = run["id"], run["run_attempt"], run["head_sha"]
        status, conclusion = run["status"], run["conclusion"]
        if (type(run_id) is not int or run_id <= 0 or type(attempt) is not int or attempt != 1
                or not re.fullmatch(r"[0-9a-f]{40}", sha)
                or run["path"] not in STAGING_PATHS
                or run["event"] != "push" or run["head_branch"] != "main"
                or run["head_repository"]["full_name"] != REPO
                or not (status == "completed" and conclusion in OUTCOMES
                        or status in ACTIVE and conclusion is None)):
            raise ValueError
        created = actions_time(run["created_at"])
        jobs, count = listing["jobs"], listing["total_count"]
        if not isinstance(jobs, list) or type(count) is not int or count != len(jobs):
            raise ValueError

        seen, starts, ends = set(), [], []
        for job in jobs:
            job_id, job_status, outcome = job["id"], job["status"], job["conclusion"]
            # The attempt-specific endpoint scopes rows even when the optional field is absent.
            job_attempt = job.get("run_attempt", attempt)
            if (type(job_id) is not int or job_id <= 0 or job_id in seen
                    or type(job["run_id"]) is not int or job["run_id"] != run_id
                    or type(job_attempt) is not int or job_attempt != attempt or job["head_sha"] != sha
                    or not (job_status == "completed" and outcome in OUTCOMES
                            or job_status in ACTIVE and outcome is None and status != "completed")):
                raise ValueError
            seen.add(job_id)
            if job_status not in {"in_progress", "completed"} or outcome == "skipped":
                continue
            runner_id = job.get("runner_id")
            if outcome == "cancelled" and (type(runner_id) is not int or runner_id <= 0):
                continue
            start = actions_time(job["started_at"])
            if start < created:
                raise ValueError
            starts.append(start)
            if job_status == "completed":
                end = actions_time(job["completed_at"])
                if end < start:
                    raise ValueError
                ends.append(end)
    except (AttributeError, KeyError, OverflowError, TypeError, ValueError):
        raise ReportError("Invalid staging timing metadata") from None

    first = min(starts) if starts else None
    return {
        "run_id": run_id, "run_attempt": attempt, "head_sha": sha,
        "status": status, "conclusion": conclusion, "job_count": count,
        "wait_before_first_job_seconds": (first - created).total_seconds() if first else None,
        "observed_writer_seconds": (max(ends) - first).total_seconds()
        if first and status == "completed" else None,
    }


def print_staging_timing():
    raw = sys.stdin.buffer.read(MAX_STAGING_TIMING_INPUT + 1)
    if len(raw) > MAX_STAGING_TIMING_INPUT:
        raise ReportError("Staging timing metadata exceeded bound")
    try:
        evidence = json.loads(raw, object_pairs_hook=unique_json_fields)
    except (ValueError, RecursionError):
        raise ReportError("Invalid staging timing JSON") from None
    print(json.dumps(staging_timing(evidence)))


def job_steps(job):
    steps = job.get("steps", [])
    if not isinstance(steps, list) or any(not isinstance(step, dict) for step in steps):
        raise ReportError("GitHub gate steps malformed")
    return steps


def evidence_step(steps, name):
    selected = [step for step in steps if step.get("name") == name]
    if len(selected) > 1:
        raise AmbiguousGateEvidence
    return selected[0] if selected else {}


def cacheable_jobs(jobs, gates):
    by_name = {job["name"]: job for job in jobs}
    if len(by_name) != len(jobs):
        return False
    if POST_DEPLOY_JOURNEY in by_name:
        by_name.setdefault(POST_DEPLOY_SMOKE, by_name[POST_DEPLOY_JOURNEY])
    for name, evidence in gates.items():
        job = by_name.get(name)
        if job is None or job["conclusion"] not in OUTCOMES:
            return False
        if evidence and job["conclusion"] not in {"skipped", "neutral", "stale"}:
            steps = [step for step in job_steps(job) if step.get("name") == evidence]
            if len(steps) != 1 or steps[0]["conclusion"] not in OUTCOMES:
                return False
    return True


def gate_result(jobs, name, evidence):
    if any(not isinstance(job, dict) for job in jobs):
        raise ReportError("GitHub gate jobs malformed")
    selected = [j for j in jobs if j.get("name") == name]
    # Preserve the smoke key for both historical jobs and the combined job.
    shared_smoke = name == POST_DEPLOY_SMOKE and not selected
    if shared_smoke:
        selected = [j for j in jobs if j.get("name") == POST_DEPLOY_JOURNEY]
    if len(selected) != 1:
        return None
    job = selected[0]
    steps = job_steps(job)
    if shared_smoke or name == POST_DEPLOY_JOURNEY:
        smoke_step = evidence_step(steps, SMOKE_STEP)
        if shared_smoke and not smoke_step:
            return None
        if smoke_step:
            smoke = smoke_step.get("conclusion")
            if shared_smoke and isinstance(smoke, str) and smoke in BAD | {"success"}:
                return {**job, "conclusion": smoke, "steps": [smoke_step]}
            if not shared_smoke and smoke != "success":
                return None
            # A failure before smoke belongs to the first gate.
    conclusion = job.get("conclusion")
    if not isinstance(conclusion, str) or conclusion not in BAD | {"success"}:
        return None
    if conclusion in BAD:
        return job
    if evidence is not None:
        recovered = evidence_step(steps, evidence).get("conclusion") == "success"
    else:
        recovered = any(j.get("name") == "staging-web" and j.get("conclusion") == "success"
                        and evidence_step(job_steps(j), "Deploy to staging").get("conclusion") == "success"
                        for j in jobs)
    return job if recovered else None


def failing_step_numbers(job):
    numbers = []
    for step in job_steps(job):
        conclusion = step.get("conclusion")
        if isinstance(conclusion, str) and conclusion in BAD:
            number = step.get("number")
            if type(number) is not int or number < 1:
                raise ReportError("GitHub failing step number malformed")
            numbers.append(str(number))
    return numbers


def newer_gate_action(newer_jobs, name, evidence, *, recovering):
    ambiguous = False
    for rows in newer_jobs:
        try:
            if gate_result(rows, name, evidence) is not None:
                return "superseded"
        except AmbiguousGateEvidence:
            ambiguous = True
    if recovering and ambiguous:
        return f"held: ambiguous evidence for {name}"
    return None


def source(issue):
    match = re.search(r"<!-- incident-source: ([1-9][0-9]*):([1-9][0-9]*) -->",
                      issue.get("body") or "")
    return tuple(map(int, match.groups())) if match else None


DELIVERY = re.compile(r"\n?<!-- incident-delivery: (\{[^\n]*\}) -->")


def unique_json_fields(pairs):
    fields = dict(pairs)
    if len(fields) != len(pairs):
        raise ValueError("duplicate evidence field")
    return fields


def delivery(issue):
    match = DELIVERY.search(issue.get("body") or "")
    if match is None:
        return None
    try:
        state = json.loads(match[1], object_pairs_hook=unique_json_fields)
        if (type(state["run_id"]) is not int or state["run_id"] <= 0
                or type(state["attempt"]) is not int or state["attempt"] <= 0
                or state["kind"] not in {"failure", "recovery"}
                or type(state["delivered"]) is not bool
                or type(state.get("page_size", 100)) is not int
                or not 1 <= state.get("page_size", 100) <= 100
                or (state["cursor"] is not None and
                    (not isinstance(state["cursor"], str) or not state["cursor"]
                     or len(state["cursor"]) > 2048))):
            raise ValueError
    except (KeyError, TypeError, ValueError, RecursionError):
        raise ReportError("Incident delivery state malformed") from None
    return state


def save_delivery(api, issue, state, dry_run):
    body = DELIVERY.sub("", issue["body"]).rstrip()
    body += "\n<!-- incident-delivery: " + json.dumps(state, separators=(",", ":")) + " -->\n"
    payload = {"body": body, "state": "open"}
    if state["delivered"] and state["kind"] == "recovery":
        payload.update(state="closed", state_reason="completed")
    if not dry_run:
        api.request("PATCH", f"/issues/{issue['number']}", payload)
    issue.update(payload)


def ensure_comment(api, issue, key, occurrence, kind, dry_run):
    return _ensure_comment(api, dict(issue) if dry_run else issue,
                           key, occurrence, kind, dry_run)


def finish_comment(api, issue, state, occurrence, kind, marker, found, dry_run):
    if not found and not dry_run:
        prefix = "Recovered." if kind == "recovery" else "Still failing."
        api.request("POST", f"/issues/{issue['number']}/comments",
                    {"body": f"{prefix}\n\nRun: {run_url(*occurrence)}\n\n{marker}"})
    state["delivered"] = True
    save_delivery(api, issue, state, dry_run)
    return True


def _ensure_comment(api, issue, key, occurrence, kind, dry_run):
    state = delivery(issue)
    if state is None or (state["run_id"], state["attempt"], state["kind"]) != (*occurrence, kind):
        # The previous completed delivery's cursor is a safe lower bound: the
        # serialized writer cannot have posted a newer occurrence before it.
        state = {"run_id": occurrence[0], "attempt": occurrence[1], "kind": kind,
                 "cursor": state["cursor"] if state else None,
                 "page_size": state.get("page_size", 100) if state else 100,
                 "delivered": False}
        save_delivery(api, issue, state, dry_run)
    if state["delivered"]:
        return True
    marker = f"<!-- incident-occurrence: {key} {occurrence[0]}:{occurrence[1]} {kind} -->"
    if api.cache_enabled and state["cursor"] is None and state.get("page_size", 100) == 100:
        try:
            rows = api.request("GET", f"/issues/{issue['number']}/comments?per_page=100&page=1")
        except ResponseTooLarge:
            rows = None
        if (isinstance(rows, list) and len(rows) < 100 and
                all(isinstance(row, dict) and isinstance(row.get("body"), str) for row in rows)):
            found = any(marker in row["body"] for row in rows)
            return finish_comment(api, issue, state, occurrence, kind, marker, found, dry_run)
    for _ in range(10):
        # Failed reads count too. Never enlarge the transport or request budget,
        # advance past unexamined bodies, or mistake an oversized page for absence.
        size = state.get("page_size", 100)
        try:
            edges, end, more = api.comment_page(issue["number"], state["cursor"], size)
        except ResponseTooLarge:
            state["page_size"] = max(1, size // 2)
            if size == 1:
                print(f"Incident #{issue['number']}: single comment response exceeded bound; "
                      "delivery pending, manual investigation required", file=sys.stderr)
                break
            continue
        for edge in edges:
            if marker in edge["node"]["body"]:
                state.update(cursor=edge["cursor"], delivered=True)
                save_delivery(api, issue, state, dry_run)
                return True
        if edges:
            state["cursor"] = end
        if not more:
            # The durable intent stays pending until POST and the final PATCH
            # succeed. A lost response is searched from its saved lower bound.
            return finish_comment(api, issue, state, occurrence, kind, marker, False, dry_run)
    # This invocation spent its bounded lookup budget. Resume next scan from
    # the durable cursor, not page one; never assume an unexamined receipt absent.
    save_delivery(api, issue, state, dry_run)
    return False


def reconcile_pending(api, issues, dry_run):
    return _reconcile_pending(api, [dict(i) for i in issues] if dry_run else issues, dry_run)


def _reconcile_pending(api, issues, dry_run):
    actions = []
    keys = {workflow + ":" + re.sub(r"[^a-z0-9]+", "-", name.lower()).strip("-")
            for workflow, gates in GATES.items() for name in gates}
    for issue in issues:
        if "pull_request" in issue:
            continue
        key = next((k for k in keys if f"<!-- incident-key: {k} -->" in (issue.get("body") or "")), None)
        if key is None:
            continue
        state = delivery(issue)
        if state is not None and not state["delivered"]:
            if source(issue) != (state["run_id"], state["attempt"]):
                raise ReportError("Incident delivery source mismatch")
            done = _ensure_comment(api, issue, key, (state["run_id"], state["attempt"]),
                                  state["kind"], dry_run)
            actions.append(f"{'delivered' if done else 'pending'} #{issue['number']}: {key}")
    return actions


def current_attempt(api, run):
    current = api.request("GET", f"/actions/runs/{run['id']}")
    if not isinstance(current, dict) or any(current.get(key) != run[key] for key in
            ("id", "head_sha", "path", "event", "head_branch")):
        raise ReportError("Untrusted gate run recheck")
    if current.get("run_attempt") != run["run_attempt"] or current.get("status") != "completed":
        return False
    if not trusted(current):
        raise ReportError("Untrusted gate run recheck")
    return True


def recent(api, dry_run=False):
    # Overlap scans for delayed schedules; source markers make replay idempotent.
    # Read the whole bounded snapshot before writes, then process in source order
    # so even a transient failure followed by recovery leaves an incident trail.
    cutoff = datetime.now(timezone.utc) - timedelta(hours=1)
    runs, history = [], {}
    for workflow in WORKFLOWS:
        rows = api.request("GET", f"/actions/workflows/{workflow}/runs?branch=main&per_page=100")["workflow_runs"]
        if not isinstance(rows, list) or len(rows) > 100:
            raise ReportError("Gate history malformed")
        if len(rows) == 100 and datetime.strptime(
                rows[-1]["created_at"], "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc) >= cutoff:
            raise ReportError("Gate history window saturated")
        history[workflow] = [r for r in rows if trusted(r)]
        for run in history[workflow]:
            if datetime.strptime(
                    run["updated_at"], "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc) >= cutoff:
                runs.append(run)
    if len(runs) > 10:
        raise ReportError("Recent gate history exceeds bound")
    candidates = {(r["id"], r["run_attempt"]) for r in runs}
    outside = []
    for workflow, rows in history.items():
        selected = [(r["id"], r["run_attempt"]) for r in runs
                    if r["path"].rsplit("/", 1)[-1] == workflow]
        outside.extend(r for r in rows if selected
                       and (r["id"], r["run_attempt"]) > min(selected)
                       and (r["id"], r["run_attempt"]) not in candidates)
    if len(outside) > 10:
        raise ReportError("Gate history replay exceeds bound")
    # Healthy gates need not have an issue. Consult newer out-of-window sources
    # before any writes, but keep ordered transitions among this scan's candidates.
    evidence = {workflow: {} for workflow in WORKFLOWS}
    for run in outside:
        if current_attempt(api, run):
            workflow = run["path"].rsplit("/", 1)[-1]
            evidence[workflow][(run["id"], run["run_attempt"])] = api.completed_jobs(run)
    # Pending deliveries outlive the moving run window. Drain them even when
    # no new source run is eligible, and allow unrelated gates to continue.
    issues = api.pages("/issues?state=all&labels=incident")
    if dry_run:
        issues = [dict(issue) for issue in issues]
    actions = _reconcile_pending(api, issues, dry_run)
    for run in sorted(runs, key=lambda r: (r["id"], r["run_attempt"])):
        workflow = run["path"].rsplit("/", 1)[-1]
        if not current_attempt(api, run):
            actions.append("superseded")
            continue
        actions.extend(report_gates(api, run, api.completed_jobs(run), issues,
                                    evidence[workflow], dry_run))
    return actions


def report(api, run_id, dry_run=False, newer_evidence=None):
    run = api.request("GET", f"/actions/runs/{run_id}")
    if not trusted(run) or run["id"] != run_id:
        raise ReportError("Untrusted or incomplete gate run")
    workflow = run["path"].rsplit("/", 1)[-1]
    attempt = run["run_attempt"]
    # A delayed green/re-run must not close a newer failure. Serialize writers
    # in the workflow, then ignore superseded runs, including newer attempts.
    # Runs are newest-created first: a newer run, if any, is in this page.
    # Do not walk all history (a busy repository can exceed the search bound).
    if newer_evidence is None:
        latest = api.request(
            "GET", f"/actions/workflows/{workflow}/runs?branch=main&per_page=100")["workflow_runs"]
        newer = [r for r in latest if trusted(r) and (r["id"], r["run_attempt"]) > (run_id, attempt)]
        if len(newer) > 10:
            raise ReportError("Gate history replay exceeds bound")
        newer_evidence = {(r["id"], r["run_attempt"]): api.pages(
            f"/actions/runs/{r['id']}/attempts/{r['run_attempt']}/jobs", "jobs") for r in newer}
    current = api.request("GET", f"/actions/runs/{run_id}")
    if current["run_attempt"] != attempt or current["status"] != "completed":
        return ["superseded"]
    jobs = api.pages(f"/actions/runs/{run_id}/attempts/{attempt}/jobs", "jobs")
    # Retain source ordering even after recovery, so a delayed older failure
    # cannot reopen the same episode. Reuse a closed keyed issue on recurrence.
    issues = api.pages("/issues?state=all&labels=incident")
    if dry_run:
        issues = [dict(issue) for issue in issues]
    actions = _reconcile_pending(api, issues, dry_run)
    return actions + report_gates(api, run, jobs, issues, newer_evidence, dry_run)


def report_gates(api, run, jobs, issues, newer_evidence, dry_run):
    run_id, attempt = run["id"], run["run_attempt"]
    workflow = run["path"].rsplit("/", 1)[-1]
    newer_jobs = [rows for occurrence, rows in newer_evidence.items()
                  if occurrence > (run_id, attempt)]
    actions = []
    for name, evidence in GATES[workflow].items():
        try:
            job = gate_result(jobs, name, evidence)
        except AmbiguousGateEvidence:
            actions.append(f"held: ambiguous evidence for {name}")
            continue
        if job is None:
            continue
        conclusion = job.get("conclusion")
        newer_action = newer_gate_action(newer_jobs, name, evidence, recovering=conclusion == "success")
        if newer_action is not None:
            actions.append(newer_action)
            continue
        failed = failing_step_numbers(job)
        # Stable workflow/job key, independent of mapping order. Names are our
        # constants, not user-controlled API strings. Never rename a live key.
        key = workflow + ":" + re.sub(r"[^a-z0-9]+", "-", name.lower()).strip("-")
        marker = f"<!-- incident-key: {key} -->"
        matches = sorted([i for i in issues if "pull_request" not in i
                          and marker in (i.get("body") or "")], key=lambda i: i["number"])
        url = run_url(run_id, attempt)
        body = (f"Run: {url}\n\nWorkflow source SHA: `{run['head_sha']}`\n\n"
                f"Gate: {name}\n\nThreshold: job and required evidence step success; "
                f"measured conclusion: {conclusion}; failing step numbers: "
                f"{', '.join(failed) or 'none reported'}.\n\n"
                "Numerical test measurements are not available in the jobs API; "
                "inspect the linked gate summary for its skip/count budget. "
                "No logs or artifacts are copied into this issue.\n")
        if workflow == "deploy-production.yml":
            body += ("\nThis is the workflow source SHA, not necessarily the selected "
                     "promotion target. The dispatch input is not exposed by the runs API; "
                     "consult the linked preflight. No production change is authorized here.\n")
        occurrence = (run_id, attempt)
        if any(delivery(i) is not None and not delivery(i)["delivered"] for i in matches):
            actions.append(f"pending: {name}")
            continue
        if any(source(i) is not None and source(i) > occurrence for i in matches):
            actions.append("superseded")
            continue
        recorded_matches = [i for i in matches if source(i) == occurrence]
        if recorded_matches:
            issue = recorded_matches[0]
            if (conclusion in BAD and "<!-- incident-notification: failure -->" in issue["body"]
                    and delivery(issue) is None):
                delivered = ensure_comment(api, issue, key, occurrence, "failure", dry_run)
                actions.append(f"commented #{issue['number']}: {name}" if delivered else f"pending: {name}")
            else:
                actions.append("superseded")
            continue
        recorded = body + f"\n{marker}\n<!-- incident-source: {run_id}:{attempt} -->\n"
        if conclusion in BAD:
            if matches:
                issue = matches[0]
                previous = DELIVERY.search(issue.get("body") or "")
                updated = dict(issue, body=recorded + "<!-- incident-notification: failure -->\n" +
                               (previous[0] if previous else ""))
                delivered = ensure_comment(api, updated, key, occurrence, "failure", dry_run)
                if not dry_run:
                    issue.update(updated)
                actions.append(f"commented #{issue['number']}: {name}" if delivered else f"pending: {name}")
            else:
                actions.append(f"opened: {name}")
                if not dry_run:
                    created = api.request("POST", "/issues", {
                        "title": f"incident: {workflow}: {name}",
                        "body": recorded, "labels": ["incident"]})
                    if not isinstance(created, dict) or type(created.get("number")) is not int:
                        raise ReportError("Issue creation returned no number")
                    issues.append({"number": created["number"], "state": "open", "body": recorded})
        else:
            for issue in matches:
                if issue.get("state") == "closed":
                    continue
                if source(issue) is None:
                    actions.append(f"held #{issue['number']}: unknown source")
                    continue
                previous = DELIVERY.search(issue.get("body") or "")
                updated = dict(issue, body=recorded + (previous[0] if previous else ""))
                delivered = ensure_comment(api, updated, key, occurrence, "recovery", dry_run)
                if not dry_run:
                    issue.update(updated)
                actions.append(f"recovered #{issue['number']}: {name}" if delivered else f"pending: {name}")
    return actions


def load_read_cache(path):
    try:
        with path.open("rb") as stream:
            raw = stream.read(MAX_CACHE_BYTES + 1)
        if len(raw) > MAX_CACHE_BYTES:
            return {}
        data = json.loads(raw)
        if not isinstance(data, dict):
            return {}
    except (OSError, ValueError, RecursionError):
        return {}
    entries = {}
    for key, entry in data.items():
        if (key in RUN_LISTS or RUN_DETAIL.fullmatch(key)) and isinstance(entry, dict):
            etag, body = entry.get("etag"), entry.get("data")
            if (isinstance(etag, str) and re.fullmatch(r'(?:W/)?"[\x21\x23-\x7e]{1,256}"', etag)
                    and isinstance(body, dict)):
                entries[key] = entry
        elif (re.fullmatch(r"[a-f0-9]{40}:/actions/runs/[1-9][0-9]*/attempts/[1-9][0-9]*/jobs", key)
              and isinstance(entry, list) and all(isinstance(job, dict) for job in entry)):
            entries[key] = entry
    return entries


def save_read_cache(path, api):
    raw = json.dumps(api.next_cache, separators=(",", ":")).encode()
    if len(raw) > MAX_CACHE_BYTES:
        return
    try:
        path.write_bytes(raw)
    except OSError:
        print("Incident read cache could not be saved", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--run-id", type=int)
    mode.add_argument("--recent", action="store_true")
    mode.add_argument("--staging-timing", action="store_true", help="read saved Actions JSON from stdin")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    if args.staging_timing:
        if args.dry_run:
            parser.error("--staging-timing is already offline")
        print_staging_timing()
        return
    if (args.run_id is not None and args.run_id <= 0) or os.environ.get("GITHUB_REPOSITORY") != REPO:
        raise ReportError("Invalid incident reporting context")
    token = os.environ.get("GITHUB_TOKEN")
    if not token:
        raise ReportError("Missing GitHub token")
    cache_path = os.environ.get("INCIDENT_READ_CACHE") if args.recent and not args.dry_run else None
    restore_path = os.environ.get("INCIDENT_RESTORE_CACHE") if cache_path else None
    ready_cache = load_read_cache(Path(restore_path)) if restore_path else {}
    api = API(token, ready_cache if cache_path else None)
    try:
        actions = recent(api, args.dry_run) if args.recent else report(api, args.run_id, args.dry_run)
    finally:
        print("GitHub readback " + json.dumps({key: api.readback[key] for key in
              ("rest", "graphql", "rest_304", "job_cache_hits")}), file=sys.stderr)
    if cache_path:
        save_read_cache(Path(cache_path), api)
    for action in actions:
        print(("DRY RUN: " if args.dry_run else "") + action)


if __name__ == "__main__":
    try:
        main()
    except ReportError as error:
        print(f"incident reporting failed: {error}", file=sys.stderr)
        sys.exit(1)
