#!/usr/bin/env python3
"""Credential-free dry-run of the staging Worker upload path.

Run AFTER the real api/mb/ingest/stream release builds exist
(workers/<name>/build). For each Worker it:

1. extracts the exact "Generate staging wrangler.toml" run script and the
   exact upload command from .github/workflows/deploy.yml,
2. runs the generation script in a throwaway fixture tree with the real
   prebuilt bundle copied in,
3. asserts the generated config has no [build] command (root or env.staging),
4. runs the pinned real Wrangler CLI with the workflow's upload argv plus
   --dry-run --outdir, with poisoned cargo/worker-build on PATH, and asserts
   nothing tried to rebuild,
5. checks query-string redaction in the staging API's serialized upload
   metadata in both mirror scenarios,
6. runs a negative control: a config WITH the custom build command must
   invoke the poisoned worker-build and be rejected.

No secrets, no Cloudflare API calls. Usage:

    GITHUB_SHA=<40 hex> python3 -I .github/scripts/check_worker_upload.py \
        --wrangler path/to/node_modules/wrangler/bin/wrangler.js

For the separate offline invocation check, pipe one normalized synthetic JSON
record to --invocation-probe-id <32 lowercase hex digits>. This mode uses no
builds or Wrangler.
"""

import argparse
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import tomllib
from email import policy
from email.parser import BytesParser
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = ".github/workflows/deploy.yml"
MANIFEST = ".github/scripts/binding_manifest.toml"
PRIVATE_CONFIG = ".github/scripts/staging_stream_config.py"
PROGRAMMATIC_CONFIG = ".github/scripts/staging_programmatic_ingest.py"
OBSERVATION = "1" * 32 + ":" + "2" * 64
STAGING_API_WORKER = "nntune-api-staging"
ART_HOST = "stream-staging.nntune.com"
ART_ORIGIN = f"https://{ART_HOST}"
DISARMED_IDENTITY_SECRET_OPTION = (
    "steps.trial-identity-secret.outcome == 'success' && "
    "format('--secrets-file {0}/trial-identity-runner.json', runner.temp)"
)
STAGING_S3_SECRET_OPTION = (
    "steps.private-s3.outcome == 'success' && "
    "format('--secrets-file {0}/private-staging-s3.json', runner.temp)"
)
MUSIC_SOURCE_SECRET_OPTION = (
    "steps.music-source.outcome == 'success' && "
    "format('--secrets-file {0}/music-source.json', runner.temp)"
)
API_SECRET_SUFFIX = (
    " ${{ " + STAGING_S3_SECRET_OPTION + " || " + DISARMED_IDENTITY_SECRET_OPTION
    + " || " + MUSIC_SOURCE_SECRET_OPTION + " || '' }}"
)
STREAM_SECRET_SUFFIX = " ${{ " + STAGING_S3_SECRET_OPTION + " || '' }}"
SYNTHETIC_INVOCATION_URL = "https://staging.example.test/v1/plans"
INVOCATION_RECORD_MAX_BYTES = 4096
BUILD_CMD = "worker-build --release -- --locked"
TIMEOUT = 600
PREPARE_MODE = "needs.gate.outputs.private_trial_prepare"
PREPARE_PLAYBACK = f"{PREPARE_MODE} == 'bootstrap' && 'true' || {PREPARE_MODE} == 'restore' && 'false' || "
PLAYBACK_ARMS = ("PRIVATE_MUSIC_STAGING_JOURNEY", "PRIVATE_PLAYBACK_STAGING_ENABLED")
KOFRA_MAPPINGS = {
    f"PRIVATE_PLAYBACK_STAGING_S3_{key}": f"needs.gate.outputs.private_trial_s3_scope != '' && vars.KOFRA_S3_{key} || "
    for key in ("ENDPOINT", "REGION")
}


class Failure(Exception):
    pass


def check(cond, message):
    if not cond:
        raise Failure(message)


# --- workflow extraction -------------------------------------------------

def job_text(text, name):
    m = re.search(rf"^  {re.escape(name)}:\n(.*?)(?=^  [\w-]+:|\Z)", text, re.M | re.S)
    check(m, f"missing job {name} in {WORKFLOW}")
    return m.group(1)


def step_text(job, step_name):
    for step in re.findall(r"^      - .*?(?=^      - |\Z)", job, re.M | re.S):
        if re.match(rf"      - name: {re.escape(step_name)}\n", step):
            return step
    raise Failure(f"missing step {step_name!r}")


def run_script(step):
    """Return the dedented `run: |` block of a step."""
    lines = step.split("\n")
    start = lines.index("        run: |") + 1
    body = []
    for line in lines[start:]:
        if line.strip() and not line.startswith(" " * 10):
            break
        body.append(line[10:])
    return "\n".join(body).rstrip("\n") + "\n"


def workflow_commands(text, worker, sha):
    job = job_text(text, f"staging-{worker}")
    gen = run_script(step_text(job, "Generate staging wrangler.toml"))
    deploy = step_text(job, f"Deploy {worker} to staging")
    m = re.search(r"^          command: (deploy .*)$", deploy, re.M)
    check(m, f"missing upload command for {worker}")
    # The dry run checks staging's upload of the CI commit.
    sha_source = "${{ needs.gate.outputs.staging_sha }}" if worker == "api" else "${{ github.sha }}"
    command = m.group(1).replace(f"BUILD_SHA:{sha_source}", f"BUILD_SHA:{sha}")
    # The credential-free fixtures omit both optional staging secret files.
    # Do not evaluate any other expression.
    if suffix := {"api": API_SECRET_SUFFIX, "stream": STREAM_SECRET_SUFFIX}.get(worker):
        check(command.endswith(suffix), f"{worker}: unexpected staging secret upload expression")
        command = command.removesuffix(suffix)
    check("${{" not in command, f"unsubstituted expression in upload command: {command}")
    argv = shlex.split(command)
    check("--no-build" not in argv, f"{worker}: upload still passes unsupported --no-build: {command}")
    check(argv[:3] == ["deploy", "--env", "staging"], f"{worker}: unexpected upload argv {argv}")
    check(f"BUILD_SHA:{sha}" in argv, f"{worker}: upload argv lacks BUILD_SHA for the commit")
    return gen, argv


def check_variable_mappings(step, keys, conditional_prefixes):
    lines = step.splitlines()
    for key in keys:
        field = f"          {key}: "
        expression = conditional_prefixes.get(key, "") + f"vars.{key}"
        expected = field + "${{ " + expression + " }}"
        check([line for line in lines if line.startswith(field)] == [expected],
              f"missing, duplicate or unexpected staging variable mapping {key}")


# --- process helpers -----------------------------------------------------

def run(argv, *, cwd, env, label):
    """Run, echo full stdout/stderr, return CompletedProcess (no raise)."""
    print(f"::group::{label}", flush=True)
    print("$ " + " ".join(shlex.quote(a) for a in argv), flush=True)
    proc = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, text=True, timeout=TIMEOUT)
    sys.stdout.write(proc.stdout)
    sys.stderr.write(proc.stderr)
    print(f"[exit {proc.returncode}]\n::endgroup::", flush=True)
    return proc


def make_tools(base, node):
    """poison/ (cargo, worker-build refuse and leave a marker) and tools/."""
    poison, tools = base / "poison", base / "tools"
    poison.mkdir()
    tools.mkdir()
    for name in ("cargo", "worker-build"):
        path = poison / name
        path.write_text(
            '#!/bin/sh\necho "$0 $*" >> "$POISON_MARKER"\n'
            'echo "poisoned $0: a second build is forbidden" >&2\nexit 97\n'
        )
        path.chmod(0o755)
    (tools / "python3").symlink_to(sys.executable)
    (tools / "node").symlink_to(node)
    return f"{poison}:{tools}:/usr/bin:/bin"


def base_env(home, path, marker):
    return {
        "PATH": path,
        "HOME": str(home),
        "XDG_CONFIG_HOME": str(home / "config"),
        "XDG_CACHE_HOME": str(home / "cache"),
        "WRANGLER_SEND_METRICS": "false",
        "WRANGLER_LOG_PATH": str(home / "logs"),
        "POISON_MARKER": str(marker),
        "CI": "1",
        "NO_COLOR": "1",
    }


# --- wrangler pin --------------------------------------------------------

def check_wrangler(wrangler, expected, env):
    check(wrangler.is_file() and wrangler.name == "wrangler.js" and wrangler.parent.name == "bin",
          f"--wrangler must be <pkg>/bin/wrangler.js, got {wrangler}")
    pkg = json.loads((wrangler.parent.parent / "package.json").read_text())
    check(pkg.get("name") == "wrangler", f"{wrangler}: package is {pkg.get('name')!r}, not wrangler")
    check(pkg.get("version") == expected,
          f"wrangler package version {pkg.get('version')} != deploy.yml WRANGLER_VERSION {expected}")
    proc = run(["node", str(wrangler), "--version"], cwd=ROOT, env=env, label="wrangler --version")
    check(proc.returncode == 0, "wrangler --version failed")
    check(re.search(rf"(?<![\w.]){re.escape(expected)}(?![\w.])", proc.stdout + proc.stderr),
          f"wrangler --version does not report {expected}")


# --- scenarios -----------------------------------------------------------

def fixture(base, worker, label):
    """Copy manifest and the real prebuilt bundle into a fresh tree."""
    tree = base / label
    wdir = tree / "workers" / worker
    src = ROOT / "workers" / worker / "build"
    check((src / "worker/shim.mjs").is_file(), f"{src}/worker/shim.mjs missing: run the real {worker} release build first")
    # The entry shim imports ../index.js, whose JS/Wasm dependencies live
    # beside worker/. Preserve the whole build output, not just the shim.
    shutil.copytree(src, wdir / "build")
    (tree / ".github/scripts").mkdir(parents=True)
    shutil.copy(ROOT / MANIFEST, tree / MANIFEST)
    if worker == "stream":
        shutil.copy(ROOT / "workers/stream/wrangler.toml", wdir / "wrangler.toml")
    if worker in ("api", "stream"):
        shutil.copy(ROOT / PRIVATE_CONFIG, tree / PRIVATE_CONFIG)
    if worker == "api":
        shutil.copy(ROOT / PROGRAMMATIC_CONFIG, tree / PROGRAMMATIC_CONFIG)
    if worker == "mb":
        shutil.copy(ROOT / ".github/scripts/staging_mb_config.py", tree / ".github/scripts")
    return tree, wdir


def generate(worker, gen_script, wdir, env, summary_env, label):
    script = wdir.parent.parent / f"generate-{worker}.sh"
    script.write_text(gen_script)
    proc = run(["bash", "--noprofile", "--norc", "-e", "-o", "pipefail", str(script)],
               cwd=wdir, env={**env, **summary_env}, label=f"{label}: generate wrangler.toml")
    check(proc.returncode == 0, f"{label}: config generation failed")
    return tomllib.loads((wdir / "wrangler.toml").read_text())


def assert_no_build(config, label):
    check("build" not in config, f"{label}: generated root config still has [build]")
    check("build" not in config.get("env", {}).get("staging", {}),
          f"{label}: generated env.staging still has [build]")


def dry_run(wrangler, argv, wdir, env, label, *, upload_body=None):
    out = wdir.parent.parent / f"out-{wdir.name}-{label}".replace(" ", "_")
    args = ["node", str(wrangler), *argv, "--dry-run", "--outdir", str(out)]
    if upload_body is not None:
        args.extend(["--outfile", str(upload_body)])
    return out, run(args, cwd=wdir, env=env, label=f"{label}: wrangler {' '.join(argv)} --dry-run")


def assert_upload_redaction(upload_body, label):
    # Wrangler --outfile writes the multipart body without its Content-Type
    # header. Recover the boundary from the first line; don't search the bundle
    # for JSON text, which could also appear inside a JS or Wasm module.
    check(upload_body.is_file(), f"{label}: Wrangler did not write the upload body")
    body = upload_body.read_bytes()
    boundary = re.match(rb"--([A-Za-z0-9_-]{1,70})\r\n", body)
    check(boundary, f"{label}: missing or invalid multipart boundary in Wrangler upload body")
    message = BytesParser(policy=policy.default).parsebytes(
        b'Content-Type: multipart/form-data; boundary="' + boundary[1] + b'"\r\n\r\n' + body
    )
    check(message.is_multipart() and not message.defects, f"{label}: malformed Wrangler upload body")
    parts = [part for part in message.iter_parts()
             if part.get_content_disposition() == "form-data"
             and part.get_param("name", header="Content-Disposition") == "metadata"]
    check(len(parts) == 1, f"{label}: expected exactly one Wrangler upload metadata part")
    try:
        metadata = json.loads(
            parts[0].get_payload(decode=True),
            object_pairs_hook=lambda pairs: unique_json_object(pairs, label="Wrangler upload metadata"),
        )
    except (ValueError, TypeError, RecursionError):
        raise Failure(f"{label}: invalid Wrangler upload metadata JSON") from None
    observability = metadata.get("observability") if isinstance(metadata, dict) else None
    check(isinstance(observability, dict) and observability.get("redact_query_string") is True,
          f"{label}: Wrangler upload metadata must set observability.redact_query_string to true")


def unique_json_object(pairs, *, label="synthetic invocation record"):
    obj = {}
    for key, value in pairs:
        check(key not in obj, f"{label} has duplicate fields")
        obj[key] = value
    return obj


def assert_production_redaction(wrangler, base, path):
    fixture = base / "production" / "web"
    fixture.mkdir(parents=True)
    home = fixture / "home"
    home.mkdir()
    # Reuse the reviewed production settings with one trivial module so the
    # hosted upload check needs no web build or environment credentials.
    config = tomllib.loads((ROOT / "apps/web/wrangler.toml").read_text())
    settings = config["env"]["production"]["observability"]
    (fixture / "wrangler.json").write_text(json.dumps({
        "name": "nntune-web", "main": "worker.mjs", "compatibility_date": "2026-10-01",
        "env": {"production": {"name": "nntune-web", "observability": settings}},
    }))
    (fixture / "worker.mjs").write_text('export default {fetch: () => new Response("ok")};\n')
    label = "production web dry run"
    upload = fixture / "upload.multipart"
    env = base_env(home, path, fixture / "unused-marker")
    _, proc = dry_run(wrangler, ["deploy", "--env", "production"], fixture, env, label,
                      upload_body=upload)
    check(proc.returncode == 0, f"{label}: Wrangler dry run failed")
    assert_upload_redaction(upload, label)


def assert_invocation_redaction(source, probe_id):
    """Validate one synthetic invocation correlated outside the request URL."""
    check(re.fullmatch(r"[0-9a-f]{32}", probe_id), "invalid synthetic invocation probe ID")
    raw = source.read(INVOCATION_RECORD_MAX_BYTES + 1)
    check(len(raw) <= INVOCATION_RECORD_MAX_BYTES, "synthetic invocation record exceeds size limit")
    check(raw.strip(), "missing synthetic invocation record")
    try:
        event = json.loads(raw.decode("utf-8"), object_pairs_hook=unique_json_object)
    except (ValueError, RecursionError):
        raise Failure("invalid synthetic invocation record JSON") from None
    check(isinstance(event, dict) and set(event) == {"kind", "worker", "probe_id", "method", "url"},
          "missing or malformed synthetic invocation record")
    check(event["kind"] == "invocation" and event["method"] == "GET",
          "expected a synthetic GET invocation record")
    check(event["worker"] == STAGING_API_WORKER, "unexpected synthetic invocation Worker")
    check(event["probe_id"] == probe_id, "synthetic invocation does not match this probe")
    # Exact comparison avoids normalizing away query delimiters or other
    # unexpected text. The diagnostics never include any input field values.
    check(event["url"] == SYNTHETIC_INVOCATION_URL,
          "synthetic invocation URL is missing or differs from the redacted URL")


def scenario(wrangler, wf_text, sha, manifest, base, path, worker, mirror, api_private=False):
    label = f"{worker}" + ("" if worker != "api" else (" mirror-present" if mirror else " mirror-absent"))
    if worker == "stream":
        label += " private-enabled" if mirror else " private-disabled"
    if api_private:
        label += " private-upload-enabled"
    tag = label.replace(" ", "_")
    gen_script, argv = workflow_commands(wf_text, worker, sha)
    workers = {w["name"]: {b["binding"]: b for b in w["binding"]} for w in manifest["worker"]}
    hd = workers["api"]["HYPERDRIVE"]["staging"]
    summary_env = {"GITHUB_STEP_SUMMARY": str(base / f"summary-{tag}.md")}
    Path(summary_env["GITHUB_STEP_SUMMARY"]).touch()
    playback_mappings = dict.fromkeys(PLAYBACK_ARMS, PREPARE_PLAYBACK)
    if worker == "api":
        summary_env.update(HYPERDRIVE_ID_STAGING=hd, API_RP_ID_STAGING="staging.nntune.com",
                           API_RP_ORIGIN_STAGING="https://staging.nntune.com")
        if mirror:
            summary_env["HYPERDRIVE_ID_MB"] = workers["api"]["MB_DB"]["staging"]
        if not api_private:
            # Armed art: routed with the mirror, inert without it.
            summary_env["ART_STAGING_ENABLED"] = "true"
    elif worker == "mb":
        summary_env["HYPERDRIVE_ID_MB"] = workers["mb"]["MB_DB"]["staging"]
    elif worker == "ingest":
        summary_env["HYPERDRIVE_ID_STAGING"] = workers["ingest"]["LIBRARY_DB"]["staging"]
    elif mirror:
        summary_env.update(
            PRIVATE_MUSIC_STAGING_JOURNEY="true", PRIVATE_PLAYBACK_STAGING_ENABLED="true",
            PRIVATE_PLAYBACK_STAGING_S3_CONFIGURATION="11111111-1111-4111-8111-111111111111",
            PRIVATE_PLAYBACK_STAGING_S3_BUCKET="nntunev2-private-fixtures-staging",
            PRIVATE_PLAYBACK_STAGING_S3_ENDPOINT="https://objects.example.test",
            PRIVATE_PLAYBACK_STAGING_S3_REGION="test-region",
            PRIVATE_PLAYBACK_STAGING_READ_OBSERVATION=OBSERVATION,
            PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE="true",
            PRIVATE_PLAYBACK_STAGING_ROOT_VERSION="22222222-2222-4222-8222-222222222222",
        )
        generator = step_text(job_text(wf_text, "staging-stream"), "Generate staging wrangler.toml")
        check_variable_mappings(generator, (key for key in summary_env if key.startswith("PRIVATE_")),
                                playback_mappings | KOFRA_MAPPINGS | {
                                    "PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE":
                                        "needs.gate.outputs.private_trial_comparison != '' && 'false' || ",
                                })
    if worker == "stream" and not mirror:
        # Disarmed Stream ignores a valid selector and never emits the flag.
        summary_env["PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE"] = "true"
    if api_private:
        summary_env.update(
            STREAM_SERVICE_STAGING="nntune-stream-staging", STREAM_STAGING_DEPLOY_ENABLED="true",
            PRIVATE_MUSIC_STAGING_JOURNEY="true", PRIVATE_PLAYBACK_STAGING_ENABLED="true",
            PRIVATE_PLAYBACK_STAGING_ENVIRONMENT="33333333-3333-4333-8333-333333333333",
            PRIVATE_PLAYBACK_STAGING_LIBRARY="44444444-4444-4444-8444-444444444444",
            PRIVATE_PLAYBACK_STAGING_S3_CONFIGURATION="11111111-1111-4111-8111-111111111111",
            PRIVATE_PLAYBACK_STAGING_S3_BUCKET="nntunev2-private-fixtures-staging",
            PRIVATE_PLAYBACK_STAGING_ROOT_VERSION="22222222-2222-4222-8222-222222222222",
        )

    home = base / f"home-{tag}"
    home.mkdir()
    marker = base / f"marker-{tag}"
    env = base_env(home, path, marker)
    tree, wdir = fixture(base, worker, f"tree-{tag}")
    if api_private:
        trial = {key: value for key, value in summary_env.items() if key != "GITHUB_STEP_SUMMARY"}
        storage = {
            "PRIVATE_PLAYBACK_STAGING_S3_ENDPOINT": "https://objects.example.test",
            "PRIVATE_PLAYBACK_STAGING_S3_REGION": "test-region",
        }
        trial_bindings = {f"PRIVATE_TRIAL_{role}_DB": str(i) * 32
                          for i, role in enumerate(("UPLOAD", "AUTH", "PUBLISH", "ENROLL", "APP"), 1)}
        trial_ids = {f"{binding}_STAGING_ID": config_id for binding, config_id in trial_bindings.items()}
        upload_settings = {"PRIVATE_TRIAL_UPLOAD_STAGING_ENABLED": "true", **trial_ids}
        generator = step_text(job_text(wf_text, "staging-api"), "Generate staging wrangler.toml")
        check("          PRIVATE_TRIAL_PREPARE_MODE: ${{ needs.gate.outputs.private_trial_prepare }}" in generator.splitlines(),
              "companion upload selection must come from the protected preparation gate")
        check_variable_mappings(generator, trial | storage | trial_ids, playback_mappings | KOFRA_MAPPINGS | {
            "STREAM_STAGING_DEPLOY_ENABLED": f"{PREPARE_MODE} != '' && 'true' || ",
        })
        trial.update(storage, PRIVATE_PLAYBACK_STAGING_READ_OBSERVATION=OBSERVATION,
                     PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE="true")
        gate = job_text(wf_text, "gate")
        selector = step_text(gate, "Validate the pipelined first-byte selector")
        check("        if:" not in selector and gate.index(selector) < gate.index("      - name: Admit private trial"),
              "the pipelined selector check must run first on every gate path")
        check_variable_mappings(selector, ["PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE"], {})
        for value, ok in (("", True), ("false", True), ("true", True), ("yes", False), ("TRUE", False)):
            checked = run(["bash", "-e", "-c", run_script(selector)], cwd=tree,
                          env={**env, "PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE": value},
                          label=f"gate pipelined selector {value!r}")
            check((checked.returncode == 0) == ok, f"gate pipelined selector mishandled {value!r}")
        preflight = step_text(gate, "Validate private staging trial settings")
        armed_push = ("(github.event_name == 'push' && (vars.PRIVATE_MUSIC_STAGING_JOURNEY != '' || "
                      "vars.PRIVATE_PLAYBACK_STAGING_ENABLED != '' || vars.PRIVATE_TRIAL_UPLOAD_STAGING_ENABLED != ''))")
        not_skipping = "        if: ${{ steps.hold.outputs.skip != 'true' && ("
        preflight_if = not_skipping + "steps.prepare.outputs.mode == 'bootstrap' || " + armed_push + ") }}"
        checkout_if = not_skipping + "github.event_name == 'workflow_dispatch' || " + armed_push + ") }}"
        checkout = re.search(r"^      - uses: actions/checkout@[^\n]*\n(.*?)(?=^      - |\Z)", gate, re.M | re.S)
        check(preflight_if in preflight.splitlines(), "trial preflight must run for bootstrap and armed pushes")
        check(checkout and checkout_if in checkout.group(1).splitlines()
              and checkout.start() < gate.index("      - name: Admit private trial"),
              "gate checkout must run before admission on dispatches and armed pushes")
        check("        id: trial" in preflight.splitlines(), "missing trial preflight output ID")
        check("browser_playback: ${{ steps.trial.outputs.browser_playback || '0' }}" in gate,
              "the protected gate must supply a default-off browser mode")
        web = job_text(wf_text, "staging-web")
        check("    needs: [gate, staging-web-build, staging-api, staging-stream]" in web.splitlines()
              and "needs.staging-web-build.result == 'success'" in web,
              "the web deploy must wait for API, Stream and a successful Web build")
        web_build = step_text(job_text(wf_text, "staging-web-build"), "Build staging web")
        check("PUBLIC_BROWSER_PLAYBACK: ${{ needs.gate.outputs.browser_playback }}" in web_build,
              "the browser build must use the validated trial gate result")
        readiness = step_text(web, "Verify armed playback deployments")
        check("        if: ${{ needs.gate.outputs.browser_playback == '1' || " + PREPARE_MODE + " == 'restore' }}" in readiness,
              "same-run deployment verification must run for private playback and restore")
        for prefix, lane in (("API", "staging-api"), ("STREAM", "staging-stream")):
            for key, source in (("RESULT", "result"), ("SOURCE_SHA", "outputs.source_sha")):
                mapping = f"          {prefix}_{key}: $" + "{{ needs." + lane + "." + source + " }}"
                check(mapping in readiness.splitlines(), f"armed web missing {prefix}_{key} mapping")
        ready_env = {**env, "API_RESULT": "success", "STREAM_RESULT": "success",
                     "GITHUB_SHA": sha, "API_SOURCE_SHA": sha, "STREAM_SOURCE_SHA": sha}
        ready_args = ["bash", "-e", "-c", run_script(readiness)]
        ready = run(ready_args, cwd=tree, env=ready_env, label="armed browser can deploy")
        check(ready.returncode == 0, "armed web refused successful same-build Workers")
        other_sha = ("1" if sha[0] == "0" else "0") + sha[1:]
        for key, value in (("API_RESULT", "failure"), ("STREAM_RESULT", "skipped"),
                           ("API_SOURCE_SHA", ""), ("STREAM_SOURCE_SHA", ""),
                           ("API_SOURCE_SHA", other_sha), ("STREAM_SOURCE_SHA", other_sha)):
            bad = run(ready_args, cwd=tree, env={**ready_env, key: value}, label=f"armed web refuses wrong {key}")
            check(bad.returncode != 0, f"armed web accepted wrong {key}")
        prepare_arms = (*PLAYBACK_ARMS, "PRIVATE_TRIAL_UPLOAD_STAGING_ENABLED", "STREAM_STAGING_DEPLOY_ENABLED")
        check_variable_mappings(preflight, trial | upload_settings,
                                dict.fromkeys(prepare_arms, "steps.prepare.outputs.mode == 'bootstrap' && 'true' || ") | {
                                    "PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE":
                                        "steps.comparison.outputs.phase && 'false' || ",
                                })
        stream_dir = tree / "workers/stream"
        stream_dir.mkdir()
        shutil.copy(ROOT / "workers/stream/wrangler.toml", stream_dir / "wrangler.toml")
        args = ["bash", "-e", "-c", run_script(preflight)]
        output = tree / "trial-output"
        trial_env = {**env, **trial, "GITHUB_OUTPUT": str(output)}
        partial = run(args, cwd=tree, env=trial_env, label="private staging refuses playback without upload")
        check(partial.returncode != 0 and not output.read_text(), "partial arm enabled the browser build")
        output.write_text("")
        off = run(args, cwd=tree, env={**trial_env, "PRIVATE_PLAYBACK_STAGING_ENABLED": "false",
                                      "PRIVATE_MUSIC_STAGING_JOURNEY": "false"}, label="private staging preflight disarmed")
        check(off.returncode == 0 and output.read_text() == "browser_playback=0\nprivate_trial_upload=0\n",
              "disarmed settings enabled the browser build")
        upload_env = trial_env | upload_settings
        output.write_text("")
        upload = run(args, cwd=tree, env=upload_env, label="armed private trial upload preflight without MB_DB")
        check(upload.returncode == 0 and output.read_text() == "browser_playback=1\nprivate_trial_upload=1\n",
              "complete settings did not arm the upload build")
        output.write_text("")
        duplicate = run(args, cwd=tree, env={**upload_env, "PRIVATE_TRIAL_AUTH_DB_STAGING_ID": "1" * 32},
                        label="private trial upload preflight refuses duplicate connection")
        check(duplicate.returncode != 0 and not output.read_text(), "trial preflight accepted duplicate connection")
        for key, value in (
            ("API_RP_ORIGIN_STAGING", ""),
            ("HYPERDRIVE_ID_STAGING", "invalid"),
            ("PRIVATE_PLAYBACK_STAGING_S3_REGION", ""),
            ("PRIVATE_PLAYBACK_STAGING_READ_OBSERVATION", "invalid"),
            ("PRIVATE_PLAYBACK_STAGING_PIPELINED_FIRST_BYTE", "yes"),
            ("STREAM_SERVICE_STAGING", "nntune-stream"),
            ("STREAM_STAGING_DEPLOY_ENABLED", ""),
            ("PRIVATE_PLAYBACK_STAGING_ENVIRONMENT", "11111111-1111-5111-8111-111111111111"),
            ("PRIVATE_PLAYBACK_STAGING_LIBRARY", "invalid"),
            ("PRIVATE_MUSIC_STAGING_JOURNEY", "false"),
        ):
            output.write_text("")
            bad = run(args, cwd=tree, env={**upload_env, key: value}, label=f"private staging preflight refuses {key}")
            check(bad.returncode != 0 and not output.read_text(), f"trial preflight accepted invalid {key}")
        summary_env.update(storage, **upload_settings)
        bootstrap = generate(worker, gen_script, wdir, env,
                             {**summary_env, "PRIVATE_TRIAL_PREPARE_MODE": "bootstrap"}, "private companion bootstrap")
        check(bootstrap["env"]["staging"]["vars"].get("PRIVATE_TRIAL_COMPANION_UPLOAD") == "true",
              "protected bootstrap did not select the companion fixture")
    config = generate(worker, gen_script, wdir, env, summary_env, label)
    assert_no_build(config, label)
    if worker == "api":
        check("PRIVATE_TRIAL_COMPANION_UPLOAD" not in config["env"]["staging"].get("vars", {}),
              "ordinary or measured staging selected the companion fixture")
    if worker in ("api", "stream"):
        check("enable_request_signal" in config["env"]["staging"]["compatibility_flags"], f"{label}: request cancellation missing")
    if worker == "stream":
        stage = config["env"].get("staging", {})
        check(set(config["env"]) == {"staging"} and config["name"] == stage.get("name") == "nntune-stream-staging",
              f"{label}: upload must target only the staging Stream Worker")
        check(all(scope.get("workers_dev") is False and scope.get("preview_urls") is False and "routes" not in scope
                  for scope in (config, stage)), f"{label}: Stream must be internal")
        check(stage["vars"].get("PRIVATE_PLAYBACK_ENABLED") == ("true" if mirror else "false"),
              f"{label}: private playback does not match the requested mode")
        check(stage.get("limits") == ({"subrequests": 132000} if mirror else None), f"{label}: Stream subrequest budget mismatch")
        check(stage["vars"].get("ENVIRONMENT") == "staging", f"{label}: Stream environment mismatch")
        check(stage["vars"].get("PRIVATE_PLAYBACK_READ_OBSERVATION") == (OBSERVATION if mirror else None),
              f"{label}: Stream observation selector mismatch")
        check(stage["vars"].get("PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE") == ("true" if mirror else None),
              f"{label}: Stream pipelined first-byte selector mismatch")
    if worker == "api":
        summary = Path(summary_env["GITHUB_STEP_SUMMARY"]).read_text()
        staging = config["env"]["staging"]
        check(staging.get("name") == STAGING_API_WORKER, f"{label}: unexpected staging API Worker")
        private_vars = {key: value for key, value in staging["vars"].items() if key.startswith("PRIVATE_PLAYBACK_")}
        expected = {key.replace("PRIVATE_PLAYBACK_STAGING_", "PRIVATE_PLAYBACK_"): value
                    for key, value in summary_env.items() if key.startswith("PRIVATE_PLAYBACK_STAGING_")
                    and key not in ("PRIVATE_PLAYBACK_STAGING_S3_ENDPOINT", "PRIVATE_PLAYBACK_STAGING_S3_REGION")}
        check(private_vars == expected, f"{label}: API private playback settings drifted")
        expected_bindings = trial_bindings.copy() if api_private else {"HYPERDRIVE": hd}
        if api_private:
            check(staging["services"] == [{"binding": "STREAM", "service": "nntune-stream-staging"}],
                  f"{label}: private API lacks its staging Stream binding")
            upload_vars = {key: value for key, value in staging["vars"].items() if key.startswith("PRIVATE_TRIAL_")}
            check(upload_vars == {
                "PRIVATE_TRIAL_UPLOAD_ENABLED": "true",
                **{key.replace("PRIVATE_PLAYBACK_STAGING_", "PRIVATE_TRIAL_"): value for key, value in storage.items()},
            }, f"{label}: private upload variables drifted")
        check(staging.get("observability", {}).get("redact_query_string") is True,
              f"{label}: staging API invocation query strings must be redacted")
        if mirror:
            expected_bindings["MB_DB"] = summary_env["HYPERDRIVE_ID_MB"]
        check(staging["hyperdrive"] == [{"binding": name, "id": value} for name, value in expected_bindings.items()],
              f"{label}: staging API Hyperdrive bindings drifted")
        art = mirror and not api_private
        check({key: staging["vars"].get(key) for key in ("ART_ENABLED", "ART_PUBLIC_ORIGIN")}
              == ({"ART_ENABLED": "1", "ART_PUBLIC_ORIGIN": ART_ORIGIN} if art
                  else {"ART_ENABLED": None, "ART_PUBLIC_ORIGIN": None}), f"{label}: art variables drifted")
        art_routes = [route for route in staging.get("routes", [])
                      if "/v1/art/" in route["pattern"] or route["pattern"].startswith(ART_HOST)]
        check(art_routes == ([{"pattern": f"{ART_HOST}/v1/art/*", "zone_name": "nntune.com"}] if art else []),
              f"{label}: art route must be exactly the public art path on the shared host")
        check(("ART_MB" in {service["binding"] for service in staging.get("services", [])}) == art,
              f"{label}: ART_MB binding does not match the art mode")
        mirror_verdict = "configured" if mirror else "absent"
        check(f"mirror: {mirror_verdict}" in summary, f"{label}: expected mirror summary to say {mirror_verdict}")

    # Keep the serialized body separate from the bundle output, and only in
    # the temporary credential-free API fixture.
    upload_body = tree / "upload.multipart" if worker == "api" else None
    out, proc = dry_run(wrangler, argv, wdir, env, label, upload_body=upload_body)
    check(proc.returncode == 0, f"{label}: wrangler dry-run failed (exit {proc.returncode})")
    if marker.exists():
        raise Failure(f"{label}: poisoned build tool was invoked:\n{marker.read_text()}")
    check("Running custom build" not in proc.stdout + proc.stderr, f"{label}: wrangler ran a custom build")
    check(out.is_dir() and any(out.iterdir()), f"{label}: dry-run wrote nothing to {out}")

    if upload_body is not None:
        assert_upload_redaction(upload_body, label)
        print(f"{label}: Wrangler upload metadata redacts query strings", flush=True)

    if worker == "api" and mirror and not api_private:
        negative_control(wrangler, argv, wdir, env, marker, label)


def negative_control(wrangler, argv, wdir, env, marker, label):
    """Same upload with the custom build command restored must hit the poison."""
    label = f"{label} negative-control"
    with open(wdir / "wrangler.toml", "a") as f:
        f.write(f'\n[build]\ncommand = "{BUILD_CMD}"\n')
    assert not marker.exists()
    _, proc = dry_run(wrangler, argv, wdir, env, label)
    check(marker.exists() and "worker-build" in marker.read_text(),
          f"{label}: custom build did not invoke the poisoned worker-build "
          "(poison is not exercised, so the no-rebuild proof is void)")
    check(proc.returncode != 0, f"{label}: wrangler accepted a failing custom build")
    marker.unlink()


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--wrangler", type=Path, help="path to wrangler/bin/wrangler.js")
    mode.add_argument("--invocation-probe-id", help="check one normalized synthetic JSON record from stdin")
    mode.add_argument("--redacted-upload", type=Path, help="verify redaction in a dry-run upload body")
    args = parser.parse_args()

    if args.invocation_probe_id is not None:
        assert_invocation_redaction(sys.stdin.buffer, args.invocation_probe_id)
        print("check_worker_upload: synthetic invocation redaction ok")
        return

    if args.redacted_upload is not None:
        assert_upload_redaction(args.redacted_upload, "production Worker")
        print("check_worker_upload: production query redaction verified")
        return

    sha = os.environ.get("GITHUB_SHA", "")
    check(re.fullmatch(r"[0-9a-f]{40}", sha), "GITHUB_SHA must be set to a 40-hex commit sha")
    node = shutil.which("node")
    check(node, "node not found on PATH")
    wf_text = (ROOT / WORKFLOW).read_text()
    m = re.search(r"^  WRANGLER_VERSION: (\S+)$", wf_text, re.M)
    check(m, "WRANGLER_VERSION not found in deploy.yml")
    manifest = tomllib.loads((ROOT / MANIFEST).read_text())

    with tempfile.TemporaryDirectory(prefix="worker-upload-") as tmp:
        base = Path(tmp)
        path = make_tools(base, node)
        home = base / "home-version"
        home.mkdir()
        wrangler = args.wrangler.resolve()
        check_wrangler(wrangler, m.group(1), base_env(home, path, base / "marker-version"))
        assert_production_redaction(wrangler, base, path)
        for worker, mirror in (("api", True), ("api", False), ("mb", False), ("ingest", False),
                               ("stream", False), ("stream", True)):
            scenario(wrangler, wf_text, sha, manifest, base, path, worker, mirror)
        scenario(wrangler, wf_text, sha, manifest, base, path, "api", False, api_private=True)
    print("check_worker_upload: ok (api with/without mirror, mb, ingest, API and Stream with/without private playback)")


if __name__ == "__main__":
    try:
        main()
    except Failure as err:
        print(f"check_worker_upload: FAIL: {err}", file=sys.stderr)
        sys.exit(1)
