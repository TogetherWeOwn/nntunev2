"""Regression tests for canonical Worker build and upload sequencing."""

import importlib.util
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
from textwrap import dedent
import tomllib
import unittest
from unittest.mock import Mock, patch
from uuid import uuid4

SPEC = importlib.util.spec_from_file_location("check_worker_upload", Path(__file__).with_name("check_worker_upload.py"))
UPLOAD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(UPLOAD)
CONFIG_SPEC = importlib.util.spec_from_file_location(
    "staging_stream_config", Path(__file__).with_name("staging_stream_config.py"),
)
STREAM_CONFIG = importlib.util.module_from_spec(CONFIG_SPEC)
CONFIG_SPEC.loader.exec_module(STREAM_CONFIG)
WORKFLOW_SPEC = importlib.util.spec_from_file_location(
    "workflow_structure", Path(__file__).with_name("test_ci_pnpm_retry.py"),
)
WORKFLOW = importlib.util.module_from_spec(WORKFLOW_SPEC)
WORKFLOW_SPEC.loader.exec_module(WORKFLOW)

ROOT = Path(__file__).resolve().parents[2]
BUILD = "worker-build --release -- --locked"


def job(text, name):
    match = re.search(rf"^  {re.escape(name)}:\n(.*?)(?=^  [\w-]+:|\Z)", text, re.M | re.S)
    if not match:
        raise AssertionError(f"missing job {name}")
    return match.group(1)


def steps(section):
    return re.findall(r"^      - .*?(?=^      - |\Z)", section, re.M | re.S)


class WorkerBuildWorkflowTests(unittest.TestCase):
    def test_worker_tool_installs_use_rust_from_an_earlier_step(self):
        rust = re.compile(r"\bworker_rust_provenance\.py[ \t]+rust\b")
        install = re.compile(r"\bworker_tools\.py[ \t]+install\b(?![ \t]+repair\b)")
        run = re.compile(r"^ {6}(?:- |  )run:.*(?:\n(?: {10}.*|[ \t]*(?=\n|$)))*", re.M)
        installations = 0
        for path in sorted((ROOT / ".github/workflows").glob("*.yml")):
            for name, section in WORKFLOW.split_jobs(path.read_text()).items():
                rust_idx = None
                for index, step in enumerate(WORKFLOW.split_steps(section)):
                    match = run.search(step)
                    if match is None:
                        continue
                    script = re.sub(r"(?m)^[ \t]*#.*$", "", match.group())
                    if rust.search(script):
                        rust_idx = index
                    if install.search(script):
                        installations += 1
                        with self.subTest(job=f"{path.name}:{name}", step=index + 1):
                            self.assertTrue(
                                rust_idx is not None and rust_idx < index,
                                "Worker tool install requires Rust setup in an earlier, separate step",
                            )
        self.assertGreater(installations, 0, "no canonical Worker tool installs found")

    def test_deploy_tool_installs_use_a_clean_build_directory(self):
        for name in ("deploy.yml", "staging-trial-provider-preflight.yml"):
            text = (ROOT / ".github/workflows" / name).read_text()
            with self.subTest(workflow=name):
                self.assertIn("worker_tools.py install", text)
                self.assertNotIn("worker-tools-target", text)
                self.assertNotIn("CARGO_TARGET_DIR", text)

    def test_api_wrangler_example_requires_query_redaction(self):
        example = (ROOT / "workers/api/wrangler.toml.example").read_text()
        _, _, block = example.partition("# [env.staging.observability]\n")
        block = block.split("\n\n", 1)[0]
        observability = tomllib.loads("\n".join(line.removeprefix("# ") for line in block.splitlines()))
        self.assertIs(observability.get("redact_query_string"), True)

    def test_production_upload_requires_query_redaction(self):
        config = tomllib.loads((ROOT / "apps/web/wrangler.toml").read_text())
        self.assertEqual(config["env"]["production"]["observability"], {
            "enabled": True,
            "head_sampling_rate": 1.0,
            "redact_query_string": True,
            "logs": {"enabled": True, "invocation_logs": True},
            "traces": {"enabled": True},
        })
        workflow = (ROOT / ".github/workflows/deploy-production.yml").read_text()
        check = workflow.index("--redacted-upload")
        readback = workflow.index(".github/scripts/production_web_redaction.py")
        self.assertLess(workflow.index("deploy --dry-run --env production"), check)
        self.assertLess(check, readback)
        self.assertLess(readback, workflow.index("versions upload --env production"))

    def test_effective_production_redaction_requires_pinned_worker_and_boolean_true(self):
        import runpy

        verify = runpy.run_path(str(ROOT / ".github/scripts/production_web_redaction.py"))["verify"]
        account, worker = "a" * 32, "b" * 32
        env = {"CLOUDFLARE_ACCOUNT_ID": account, "WORKER_ID": worker, "CLOUDFLARE_API_TOKEN": "synthetic"}
        prefix = f"/client/v4/accounts/{account}/workers"
        identity = {"id": worker, "name": "nntune-web"}
        for value in (True, False, "true", None):
            read = Mock(side_effect=[identity, {"observability": {"redact_query_string": value}}])
            self.assertIs(verify(env, read), value is True)
            self.assertEqual([call.args[0] for call in read.call_args_list], [
                f"{prefix}/workers/{worker}", f"{prefix}/scripts/nntune-web/settings",
            ])
        read = Mock(return_value={**identity, "name": "nntune-web-staging"})
        self.assertFalse(verify(env, read))
        self.assertEqual(read.call_count, 1)

    def test_production_web_observability_applies_the_reviewed_block_to_the_pinned_worker(self):
        import runpy

        module = runpy.run_path(str(ROOT / ".github/scripts/production_web_redaction.py"))
        apply, reviewed = module["apply"], module["reviewed_observability"]()
        self.assertEqual(reviewed, tomllib.loads((ROOT / "apps/web/wrangler.toml").read_text())
                         ["env"]["production"]["observability"])
        self.assertIs(reviewed["redact_query_string"], True)
        account, worker = "a" * 32, "b" * 32
        env = {"CLOUDFLARE_ACCOUNT_ID": account, "WORKER_ID": worker, "CLOUDFLARE_API_TOKEN": "synthetic"}
        prefix = f"/client/v4/accounts/{account}/workers"
        identity = {"id": worker, "name": "nntune-web"}
        echoed = {"observability": {**reviewed, "head_sampling_rate": 1, "logs": {**reviewed["logs"], "persist": True}}}
        patch = Mock(return_value=echoed)
        self.assertTrue(apply(env, Mock(return_value=identity), patch))
        patch.assert_called_once_with(f"{prefix}/scripts/nntune-web/script-settings", "synthetic",
                                      {"observability": reviewed})
        for drift in ({"traces": {"enabled": False}}, {"redact_query_string": 1}, {"logs": None}):
            result = {"observability": {**echoed["observability"], **drift}}
            self.assertFalse(apply(env, Mock(return_value=identity), Mock(return_value=result)), drift)
        unknown, unavailable = module["OutcomeUnknown"], module["Unavailable"]
        lost = Mock(side_effect=unknown("provider-transport"))
        for readback, expected in ((echoed, True), ({"observability": None}, False)):
            read = Mock(side_effect=[identity, readback])
            self.assertIs(apply(env, read, lost), expected)
            self.assertEqual(read.call_args_list[-1].args[0], f"{prefix}/scripts/nntune-web/script-settings")
        with self.assertRaises(unknown):  # Lost response and failed readback: unverified, never "not applied".
            apply(env, Mock(side_effect=[identity, unavailable("provider-transport")]), lost)
        for refused in (unavailable("settings-auth-denied"), unknown("settings-unverified")):
            read = Mock(side_effect=[identity, echoed])
            with self.assertRaises(unavailable):  # Never reconciled, even when settings already match.
                apply(env, read, Mock(side_effect=refused))
            self.assertEqual(read.call_count, 1)
        for wrong in ({**identity, "name": "nntune-web-staging"}, {**identity, "id": "c" * 32}):
            patch = Mock()
            self.assertFalse(apply(env, Mock(return_value=wrong), patch))
            patch.assert_not_called()
        with tempfile.TemporaryDirectory() as temp:
            unredacted = Path(temp, "wrangler.toml")
            unredacted.write_text("[env.production.observability]\nenabled = true\n")
            with self.assertRaises(ValueError):
                module["reviewed_observability"](unredacted)

    def test_production_web_observability_patch_transport_and_cli_fail_closed(self):
        import io
        import runpy

        path = ROOT / ".github/scripts/production_web_redaction.py"
        module = runpy.run_path(str(path))
        unavailable = module["Unavailable"]
        sent = []

        def connection(reply):
            class Fake:
                def __init__(self, host, timeout):
                    sent.append({"host": host})
                    self.sock = Mock(makefile=Mock(side_effect=reply if reply is TimeoutError else lambda m: io.BytesIO(reply)))

                def connect(self):
                    if reply is None:
                        raise ConnectionRefusedError

                def request(self, method, target, body=None, headers=None):
                    sent[-1].update(method=method, target=target, body=json.loads(body), headers=headers)
                    if reply is BrokenPipeError:  # The first write failed: possibly nothing was sent.
                        raise BrokenPipeError

                def close(self):
                    pass
            return Fake

        def reply(status, payload):
            body = json.dumps(payload).encode()
            return b"HTTP/1.1 %d X\r\nContent-Length: %d\r\n\r\n" % (status, len(body)) + body

        ok = {"success": True, "errors": [], "result": {"observability": {"enabled": True}}}
        with patch("http.client.HTTPSConnection", connection(reply(200, ok))):
            self.assertEqual(module["provider_patch"]("/p", "synthetic", {"observability": {"enabled": True}}),
                             ok["result"])
        self.assertEqual(sent[-1]["host"], "api.cloudflare.com")
        self.assertEqual((sent[-1]["method"], sent[-1]["target"], sent[-1]["body"]),
                         ("PATCH", "/p", {"observability": {"enabled": True}}))
        self.assertEqual([sent[-1]["headers"][key] for key in ("Authorization", "Content-Type")],
                         ["Bearer synthetic", "application/json"])
        for status, payload in ((403, ok), (500, ok), (200, {**ok, "success": False}),
                                (200, {**ok, "errors": [{"code": 1}]}), (200, {**ok, "result": []})):
            with patch("http.client.HTTPSConnection", connection(reply(status, payload))):
                with self.assertRaises(unavailable, msg=(status, payload)) as raised:
                    module["provider_patch"]("/p", "synthetic", {})
                self.assertNotIsInstance(raised.exception, module["OutcomeUnknown"])
        unverified, lost = ("OutcomeUnknown", "settings-unverified"), ("OutcomeUnknown", "provider-transport")
        for reply, expected in ((b"HTTP/1.1 200 X\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\n{}", unverified),
                                (b"HTTP/1.1 200 X\r\nContent-Length: " + b"9" * 5000 + b"\r\n\r\n", unverified),
                                (b"", unverified), (BrokenPipeError, unverified), (TimeoutError, lost),
                                (None, ("Unavailable", "provider-transport"))):  # None: connection refused.
            with patch("http.client.HTTPSConnection", connection(reply)), self.assertRaises(unavailable) as raised:
                module["provider_patch"]("/p", "synthetic", {})
            self.assertEqual((type(raised.exception).__name__, str(raised.exception)), expected)
        for args in (["apply"], ["verify"], ["bogus"]):
            result = subprocess.run([sys.executable, "-I", str(path), *args], env={"PATH": "/usr/bin:/bin"},
                                    capture_output=True, text=True, timeout=10)
            self.assertNotEqual(result.returncode, 0, args)
            self.assertIn("observability not applied" if args == ["apply"] else "", result.stdout)

    def test_production_web_observability_runs_after_read_only_gates_and_blocks_upload(self):
        import yaml

        steps = yaml.safe_load((ROOT / ".github/workflows/deploy-production.yml").read_text())[
            "jobs"]["deploy-production"]["steps"]
        names = [step.get("name") for step in steps]
        at = {name: names.index(name) for name in (
            "Require a valid production Web Analytics token before any production write",
            "Require verified private rollback target before upload",
            "Require one-time production seed deployment",
            "Apply reviewed production observability before upload",
            "Require effective production query redaction before upload",
            "Upload reviewed production version without changing triggers",
        )}
        self.assertEqual(sorted(at.values()), list(at.values()))
        apply = steps[at["Apply reviewed production observability before upload"]]
        self.assertEqual(apply["run"],
                         "exec timeout -k 2s 30s python3 -I .github/scripts/production_web_redaction.py apply")
        self.assertEqual(apply["if"], "inputs.mode == 'promote'")
        self.assertRegex(steps[at["Require effective production query redaction before upload"]]["run"], r"redaction\.py$")
        self.assertEqual(sum("redaction.py apply" in str(step.get("run")) for step in steps), 1)
        self.assertFalse([step["name"] for step in steps if "continue-on-error" in step])
        early = steps[at["Require a valid production Web Analytics token before any production write"]]
        site_tag = "ab" * 16
        for value, code in (("", 0), (site_tag, 0), (site_tag.upper(), 1), (site_tag[:-1], 1), ("off", 1),
                            ("$(id)" + site_tag, 1)):
            result = subprocess.run(["bash", "-e", "-c", early["run"]], env={"PATH": "/usr/bin:/bin", "RUM_TOKEN": value},
                                    capture_output=True, text=True, timeout=10)
            self.assertEqual(result.returncode, code, value)

    def test_synthetic_invocation_record(self):
        probe_id = uuid4().hex
        clean_url = "https://staging.example.test/v1/plans"
        probe_url = clean_url + "?redaction_probe=synthetic-only"
        event = {
            "kind": "invocation",
            "worker": "nntune-api-staging",
            "probe_id": probe_id,
            "method": "GET",
            "url": clean_url,
        }
        command = [sys.executable, "-I", SPEC.origin, "--invocation-probe-id"]
        record = json.dumps(event).encode()

        def verify(raw, expected=probe_id):
            return subprocess.run([*command, expected], input=raw, capture_output=True, timeout=5)

        passed = verify(record)
        self.assertEqual((passed.returncode, passed.stdout, passed.stderr),
                         (0, b"check_worker_upload: synthetic invocation redaction ok\n", b""))

        url_error = "synthetic invocation URL is missing or differs from the redacted URL"
        for case, raw, diagnostic in (
            ("missing event", b"", "missing synthetic invocation record"),
            ("empty event", b"{}", "missing or malformed synthetic invocation record"),
            ("wrong method", json.dumps(event | {"method": "POST"}).encode(),
             "expected a synthetic GET invocation record"),
            ("wrong event kind", json.dumps(event | {"kind": "log"}).encode(),
             "expected a synthetic GET invocation record"),
            ("wrong Worker", json.dumps(event | {"worker": "synthetic-web-worker"}).encode(),
             "unexpected synthetic invocation Worker"),
            ("stale marker", json.dumps(event | {"probe_id": uuid4().hex}).encode(),
             "synthetic invocation does not match this probe"),
            ("missing URL", json.dumps(event | {"url": None}).encode(), url_error),
            ("retained query", json.dumps(event | {"url": probe_url}).encode(), url_error),
            ("query delimiter", json.dumps(event | {"url": clean_url + "?"}).encode(), url_error),
            *((
                f"retained {key}",
                json.dumps(event | {"url": f"{clean_url}?{key}=synthetic-canary"}).encode(),
                url_error,
            ) for key in ("p", "t", "s", "u", "apiKey", "password", "token")),
            ("duplicate field", b'{"url":"synthetic-duplicate",' + record[1:],
             "synthetic invocation record has duplicate fields"),
            ("two records", record + b"\n" + record, "invalid synthetic invocation record JSON"),
            ("malformed", b'{"url":"synthetic-incomplete"', "invalid synthetic invocation record JSON"),
            ("oversized", record + b" " * 4096, "synthetic invocation record exceeds size limit"),
        ):
            with self.subTest(case=case):
                refused = verify(raw)
                self.assertEqual((refused.returncode, refused.stdout, refused.stderr),
                                 (1, b"", f"check_worker_upload: FAIL: {diagnostic}\n".encode()))

        invalid_marker = verify(json.dumps(event | {"probe_id": ""}).encode(), "")
        self.assertEqual((invalid_marker.returncode, invalid_marker.stdout, invalid_marker.stderr),
                         (1, b"", b"check_worker_upload: FAIL: invalid synthetic invocation probe ID\n"))

    def test_synthetic_invocation_rejects_wrong_rendered_worker(self):
        workflow = (ROOT / UPLOAD.WORKFLOW).read_text()
        manifest = {"worker": [{"name": "api", "binding": [{"binding": "HYPERDRIVE", "staging": "1" * 32}]}]}
        config = {"env": {"staging": {
            "name": "synthetic-web-worker",
            "compatibility_flags": ["enable_request_signal"],
            "observability": {"redact_query_string": True},
        }}}
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            with (
                patch.object(UPLOAD, "fixture", return_value=(base, base)),
                patch.object(UPLOAD, "generate", return_value=config),
                patch.object(UPLOAD, "dry_run") as upload,
            ):
                with self.assertRaisesRegex(UPLOAD.Failure, "unexpected staging API Worker"):
                    UPLOAD.scenario(None, workflow, "1" * 40, manifest, base, "", "api", False)
                upload.assert_not_called()

    def test_worker_upload_fixture_omits_only_the_exact_staging_secret_suffixes(self):
        workflow = (ROOT / UPLOAD.WORKFLOW).read_text()
        sha = "1" * 40
        for worker in ("api", "stream"):
            _, argv = UPLOAD.workflow_commands(workflow, worker, sha)
            self.assertEqual(argv, ["deploy", "--env", "staging", "--var", f"BUILD_SHA:{sha}"])
        changed = workflow.replace("trial-identity-runner.json', runner.temp)", "trial-identity-runner.json', github.sha)")
        self.assertNotEqual(changed, workflow)
        with self.assertRaisesRegex(UPLOAD.Failure, "unexpected staging secret upload expression"):
            UPLOAD.workflow_commands(changed, "api", sha)
        unpinned = workflow.replace("BUILD_SHA:${{ needs.gate.outputs.staging_sha }}", "BUILD_SHA:${{ github.sha }}")
        with self.assertRaisesRegex(UPLOAD.Failure, "unsubstituted expression in upload command"):
            UPLOAD.workflow_commands(unpinned, "api", sha)

    def assert_scoped_staging_s3_credentials(self, legacy):
        env = legacy | {
            "PRIVATE_PLAYBACK_STAGING_S3_BUCKET": STREAM_CONFIG.KOFRA_STAGING_BUCKET,
            "KOFRA_S3_BUCKET": STREAM_CONFIG.KOFRA_STAGING_BUCKET,
            "KOFRA_S3_ENDPOINT": "https://s3.kofra.app",
            "KOFRA_S3_REGION": "auto",
            "KOFRA_S3_RW_ACCESS_KEY_ID": "TESTWRITE",
            "KOFRA_S3_RW_SECRET_ACCESS_KEY": "synthetic-write-key",
            "KOFRA_S3_RO_ACCESS_KEY_ID": "TESTREAD",
            "KOFRA_S3_RO_SECRET_ACCESS_KEY": "synthetic-read-key",
        }
        with self.assertRaisesRegex(ValueError, "dedicated Kofra staging bucket"):
            STREAM_CONFIG.staging_provider(env | {"KOFRA_S3_BUCKET": "nntune-prod"})
        env = STREAM_CONFIG.staging_provider(env)
        with self.assertRaisesRegex(ValueError, "requires the validated credential scope"):
            STREAM_CONFIG.api_vars(env)
        env[STREAM_CONFIG.S3_SCOPE_KEY] = STREAM_CONFIG.credential_scope(env)
        self.assertTrue(STREAM_CONFIG.trial_env_credentials(env, armed=True))
        for overrides in (
            {"KOFRA_S3_RW_SECRET_ACCESS_KEY": ""},
            {"KOFRA_S3_RO_ACCESS_KEY_ID": "TESTWRITE"},
            {"PRIVATE_PLAYBACK_STAGING_S3_ENDPOINT": "https://other.example.test"},
        ):
            with self.subTest(field=next(iter(overrides))), self.assertRaises(ValueError):
                STREAM_CONFIG.trial_env_credentials(env | overrides, armed=True)

    def test_private_upload_uses_the_gate_and_checks_all_connections_before_deploy(self):
        text = (ROOT / ".github/workflows/deploy.yml").read_text()
        gate = job(text, "gate")
        self.assertIn("private_trial_upload: ${{ steps.trial.outputs.private_trial_upload || '0' }}", gate)
        items = steps(job(text, "staging-api"))
        build, generate, cache, deploy = (
            next(i for i, step in enumerate(items) if name in step)
            for name in ("Build api with canonical tools", "Generate staging wrangler.toml",
                         "Require uncached private trial connections", "id: deploy\n")
        )
        self.assertIn(BUILD + " --features encrypted-upload-caller 2>&1 | tee", items[build])
        self.assertIn("          private_playback=$(python3 -I ../../.github/scripts/staging_stream_config.py --api-vars)", items[generate])
        self.assertIn("--trial-db-bindings >> wrangler.toml", items[generate])
        self.assertLess(generate, cache)
        self.assertLess(cache, deploy)
        self.assertIn("needs.gate.outputs.private_trial_upload == '1'", items[cache])
        self.assertIn('expected = {"upload": 1, "all": 4, "app": 1}.get(os.environ.get("PRIVATE_TRIAL_IDENTITY_MODE"), 5)', items[cache])
        self.assertIn('while IFS= read -r id; do\n            ./check_hyperdrive_cache.sh --config-id "$id"', items[cache])

    def test_private_upload_requires_explicitly_disabled_cache_on_each_connection(self):
        workflow = (ROOT / UPLOAD.WORKFLOW).read_text()
        step = UPLOAD.step_text(UPLOAD.job_text(workflow, "staging-api"), "Require uncached private trial connections")
        script = UPLOAD.run_script(step)
        config_ids = {
            role.lower(): f"{index:032x}"
            for index, role in enumerate(STREAM_CONFIG.ARMED_TRIAL_DATABASES, 1)
        }
        bindings = {f"PRIVATE_TRIAL_{role.upper()}_DB_STAGING_ID": value for role, value in config_ids.items()}
        config = STREAM_CONFIG.trial_db_bindings({"PRIVATE_TRIAL_UPLOAD_STAGING_ENABLED": "true", **bindings})
        provider = "https://api.cloudflare.com/client/v4/accounts/" + "a" * 32 + "/hyperdrive/configs/"
        # Cloudflare's GET wraps the config and its caching object in result.
        responses = {
            provider + config_id: {
                "success": True, "errors": [], "messages": [],
                "result": {
                    "id": config_id, "name": f"trial-{role}",
                    "origin": {
                        "host": "trial-db.example.test", "database": "synthetic_trial",
                        "scheme": "postgresql", "user": f"synthetic_{role}", "access_client_id": "fixture-client",
                    },
                    "mtls": {"sslmode": "verify-full", "ca_certificate_id": "b" * 32},
                    "caching": {"disabled": True},
                },
            }
            for role, config_id in config_ids.items()
        }

        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            (work / "wrangler.toml").write_text("\n".join(config))
            (work / "check_hyperdrive_cache.sh").symlink_to(ROOT / "workers/api/check_hyperdrive_cache.sh")
            # Give the workflow shell only the tools this fixture needs. Curl
            # serves local fixtures and refuses URLs outside the expected GETs.
            for command in ("bash", "python3", "mktemp", "rm"):
                path = shutil.which(command)
                self.assertIsNotNone(path, command)
                (work / command).symlink_to(path)
            curl = work / "curl"
            curl.write_text("#!" + sys.executable + " -I\n" + dedent("""\
                import json
                from pathlib import Path
                import sys

                args = sys.argv[1:]
                url = args[-1]
                response = json.loads(Path("provider.json").read_text())[url]
                with Path("requests").open("a") as requests:
                    requests.write(url + "\\n")
                Path(args[args.index("-o") + 1]).write_text(json.dumps(response))
                print(200)
                """))
            curl.chmod(0o700)
            requests = work / "requests"

            def run_cache_step():
                (work / "provider.json").write_text(json.dumps(responses))
                requests.write_text("")
                return subprocess.run([str(work / "bash"), "-c", script], cwd=work, capture_output=True,
                                      text=True, timeout=10, env={
                                          "PATH": tmp, "TMPDIR": tmp,
                                          "CLOUDFLARE_ACCOUNT_ID": "a" * 32,
                                          "CLOUDFLARE_API_TOKEN": "fixture-token",
                                      })

            passed = run_cache_step()
            self.assertEqual(passed.returncode, 0, passed.stderr)
            self.assertCountEqual(requests.read_text().splitlines(), responses.keys())

            for response in responses.values():
                result = response["result"]
                for caching in (None, {}, {"disabled": False}):
                    with self.subTest(config=result["id"], caching=caching):
                        if caching is None:
                            del result["caching"]
                        else:
                            result["caching"] = caching
                        refused = run_cache_step()
                        self.assertEqual(refused.returncode, 1, refused.stderr)
                        self.assertIn(f'config {result["id"]} must have query caching disabled', refused.stderr)
                result["caching"] = {"disabled": True}

    def test_private_upload_is_default_off_and_uses_distinct_bindings_without_live_mirror(self):
        self.assertEqual(STREAM_CONFIG.api_vars({}), [])
        self.assertEqual(STREAM_CONFIG.trial_db_bindings({}), [])
        armed = {"PRIVATE_TRIAL_UPLOAD_STAGING_ENABLED": "true"}
        with self.assertRaisesRegex(ValueError, "staged playback"):
            STREAM_CONFIG.api_vars(armed)
        env = armed | {
            "PRIVATE_PLAYBACK_STAGING_ENABLED": "true",
            "PRIVATE_MUSIC_STAGING_JOURNEY": "true",
            "STREAM_STAGING_DEPLOY_ENABLED": "true",
            "STREAM_SERVICE_STAGING": "nntune-stream-staging",
            "PRIVATE_PLAYBACK_STAGING_ENVIRONMENT": "11111111-1111-4111-8111-111111111111",
            "PRIVATE_PLAYBACK_STAGING_LIBRARY": "22222222-2222-4222-8222-222222222222",
            "PRIVATE_PLAYBACK_STAGING_S3_CONFIGURATION": "33333333-3333-4333-8333-333333333333",
            "PRIVATE_PLAYBACK_STAGING_ROOT_VERSION": "44444444-4444-4444-8444-444444444444",
            "PRIVATE_PLAYBACK_STAGING_S3_BUCKET": STREAM_CONFIG.FIXTURE_BUCKET,
            "PRIVATE_PLAYBACK_STAGING_S3_ENDPOINT": "https://objects.example.test",
            "PRIVATE_PLAYBACK_STAGING_S3_REGION": "test-region",
        }
        bindings = {
            f"PRIVATE_TRIAL_{role}_DB_STAGING_ID": str(index) * 32
            for index, role in enumerate(STREAM_CONFIG.ARMED_TRIAL_DATABASES, 1)
        }
        variables = tomllib.loads("\n".join(STREAM_CONFIG.api_vars(env)))
        self.assertEqual(variables["PRIVATE_TRIAL_UPLOAD_ENABLED"], "true")
        self.assertEqual(variables["PRIVATE_TRIAL_S3_ENDPOINT"], "https://objects.example.test")
        config = tomllib.loads("\n".join(STREAM_CONFIG.trial_db_bindings(env | bindings)))
        self.assertEqual(set(config["env"]), {"staging"})
        trial_bindings = config["env"]["staging"]["hyperdrive"]
        self.assertIn({"binding": "PRIVATE_TRIAL_APP_DB", "id": bindings["PRIVATE_TRIAL_APP_DB_STAGING_ID"]}, trial_bindings)
        self.assertEqual(len(trial_bindings), 5)
        with self.assertRaisesRegex(ValueError, "distinct scoped binding"):
            STREAM_CONFIG.trial_db_bindings(env | bindings | {"PRIVATE_TRIAL_APP_DB_STAGING_ID": ""})
        with self.assertRaisesRegex(ValueError, "Arm private trial upload and staged playback together"):
            STREAM_CONFIG.api_vars(env | {"PRIVATE_TRIAL_UPLOAD_STAGING_ENABLED": "false"})
        manifest = tomllib.loads((ROOT / ".github/scripts/binding_manifest.toml").read_text())
        ordinary = next(w for w in manifest["worker"] if w["name"] == "api")["binding"][0]
        for invalid in ("", "1" * 32, ordinary["prod"], ordinary["staging"]):
            with self.subTest(invalid=invalid), self.assertRaisesRegex(ValueError, "distinct scoped binding"):
                STREAM_CONFIG.trial_db_bindings(env | bindings | {"PRIVATE_TRIAL_AUTH_DB_STAGING_ID": invalid})
        self.assert_scoped_staging_s3_credentials(env)

    def test_lost_trial_connection_create_prepares_original_binding(self):
        # Offline C1 runbook fixture. These are normalized, synthetic records
        # from the attempt, provider lookup and protected SQL/transport pins.
        request_ref = "synthetic-enroll-request"
        requested = {
            "account": "synthetic-trial-account",
            "binding": "PRIVATE_TRIAL_ENROLL_DB",
            "database": ("nntunev2_staging", 40200),
            "role": ("fixture_enroll", 40204),
            "origin": "trial.example.invalid",
            "access_client_ref": "synthetic-serving-client",
            "origin_ca_ref": "synthetic-trial-ca",
            "sslmode": "verify-full",
            "caching_disabled": True,
        }
        config_id = "4" * 32
        configs, protected_results = [], {}

        def lose_create_response(ref, scope):
            configs.append(scope | {"id": config_id})
            protected_results[scope["account"], ref] = config_id
            raise TimeoutError("synthetic response lost after create")

        create = Mock(side_effect=lose_create_response)

        def plan_handoff(results, readbacks, *, sent):
            if not sent:
                return {"next_action": "create", "connection": None}
            bound_id = results.get((requested["account"], request_ref))
            expected = requested | {"id": bound_id}
            matches = [row for row in readbacks if row == expected] if bound_id else []
            if len(matches) != 1:
                return {"next_action": "reconcile", "connection": None}
            return {"next_action": "prepare", "connection": matches[0]}

        def execute_create_step(plan):
            if plan["next_action"] == "create":
                create(request_ref, requested)

        with self.assertRaises(TimeoutError):
            execute_create_step(plan_handoff({}, [], sent=False))

        original = requested | {"id": config_id}
        unrelated = original | {"id": "9" * 32}
        handoff = plan_handoff(protected_results, [unrelated, *configs], sent=True)
        self.assertEqual(handoff, {"next_action": "prepare", "connection": original})
        execute_create_step(handoff)
        for case, results, readbacks in (
            ("missing", protected_results, [unrelated]),
            ("duplicate", protected_results, configs * 2),
            ("unbound", {}, configs),
            ("wrong request", {(requested["account"], "synthetic-other-request"): config_id}, configs),
            ("wrong account", protected_results, [original | {"account": "other-account"}]),
            ("wrong role", protected_results, [original | {"role": ("fixture_enroll", 40205)}]),
        ):
            with self.subTest(case=case):
                self.assertEqual(plan_handoff(results, readbacks, sent=True),
                                 {"next_action": "reconcile", "connection": None})

        connection = handoff["connection"]
        already_verified = {"UPLOAD": "1" * 32, "AUTH": "2" * 32, "PUBLISH": "3" * 32}
        inputs = {f"PRIVATE_TRIAL_{role}_DB_STAGING_ID": value for role, value in already_verified.items()}
        inputs[f"{connection['binding']}_STAGING_ID"] = connection["id"]
        rendered = STREAM_CONFIG.trial_db_bindings(inputs | {"PRIVATE_TRIAL_IDENTITY_MODE": "all"})
        bindings = tomllib.loads("\n".join(rendered))["env"]["staging"]["hyperdrive"]
        self.assertEqual(bindings, [
            {"binding": f"PRIVATE_TRIAL_{role}_DB", "id": value}
            for role, value in (already_verified | {"ENROLL": config_id}).items()
        ])
        create.assert_called_once_with(request_ref, requested)

    def test_stream_config_is_internal_and_uses_the_dedicated_fixture_bucket(self):
        source = tomllib.loads((ROOT / "workers/stream/wrangler.toml").read_text())
        off = tomllib.loads(STREAM_CONFIG.render(source, {}))
        self.assertEqual(off["env"]["staging"]["vars"], {"ENVIRONMENT": "staging", "PRIVATE_PLAYBACK_ENABLED": "false"})
        env = {
            "PRIVATE_PLAYBACK_STAGING_ENABLED": "true", "PRIVATE_MUSIC_STAGING_JOURNEY": "true",
            "PRIVATE_PLAYBACK_STAGING_S3_CONFIGURATION": "11111111-1111-4111-8111-111111111111",
            "PRIVATE_PLAYBACK_STAGING_S3_BUCKET": STREAM_CONFIG.FIXTURE_BUCKET,
            "PRIVATE_PLAYBACK_STAGING_S3_ENDPOINT": "https://objects.example.test",
            "PRIVATE_PLAYBACK_STAGING_S3_REGION": "test-region",
            "PRIVATE_PLAYBACK_STAGING_ROOT_VERSION": "22222222-2222-4222-8222-222222222222",
        }
        on = tomllib.loads(STREAM_CONFIG.render(source, env))
        self.assertEqual(set(on["env"]), {"staging"})
        stage = on["env"]["staging"]
        self.assertEqual(stage["services"], [{"binding": "API", "service": "nntune-api-staging"}])
        self.assertFalse(stage["workers_dev"] or stage["preview_urls"])
        self.assertNotIn("routes", stage)
        self.assertEqual(stage["vars"]["PRIVATE_PLAYBACK_S3_BUCKET"], STREAM_CONFIG.FIXTURE_BUCKET)
        for key, value in (
            ("PRIVATE_MUSIC_STAGING_JOURNEY", ""),
            ("PRIVATE_PLAYBACK_STAGING_S3_BUCKET", "nntunev2-audio-prod"),
            ("PRIVATE_PLAYBACK_STAGING_S3_ENDPOINT", "https://name@objects.example.test"),
            ("PRIVATE_PLAYBACK_STAGING_S3_CONFIGURATION", "11111111-1111-5111-8111-111111111111"),
            ("PRIVATE_PLAYBACK_STAGING_ROOT_VERSION", "22222222-2222-4222-7222-222222222222"),
            ("PRIVATE_PLAYBACK_STAGING_ROOT_VERSION", ""),
        ):
            with self.subTest(key=key), self.assertRaises(ValueError):
                STREAM_CONFIG.render(source, env | {key: value})

    def test_upload_redaction_requires_boolean_true_in_metadata(self):
        boundary = b"------formdata-undici-test"

        def part(disposition, payload):
            return (boundary + b'\r\nContent-Disposition: form-data; name="' + disposition
                    + b'"\r\n\r\n' + payload + b'\r\n')

        enabled = b'{"observability":{"redact_query_string":true}}'
        metadata = part(b"metadata", enabled)
        # A matching string buried in the bundle is never metadata evidence.
        wasm = part(b"index.wasm", b"\x00asm\xff" + enabled)
        close = boundary + b"--\r\n"
        with tempfile.TemporaryDirectory() as tmp:
            body = Path(tmp) / "upload.multipart"
            with self.assertRaisesRegex(UPLOAD.Failure, "did not write the upload body"):
                UPLOAD.assert_upload_redaction(body, "api")
            body.write_bytes(wasm + metadata + close)
            UPLOAD.assert_upload_redaction(body, "api")

            for name, data, error in (
                ("no boundary", enabled, "multipart boundary"),
                ("truncated", metadata, "malformed Wrangler upload body"),
                ("no metadata", wasm + close, "exactly one"),
                ("duplicate", metadata + metadata + close, "exactly one"),
                ("invalid JSON", part(b"metadata", b"{") + close, "invalid .* JSON"),
                ("duplicate JSON field", part(b"metadata",
                   b'{"observability":{"redact_query_string":false,"redact_query_string":true}}') + close,
                 "duplicate fields"),
                ("missing observability", part(b"metadata", b"{}") + close, "must set"),
                ("missing redaction", part(b"metadata", b'{"observability":{}}') + close, "must set"),
                ("disabled", part(b"metadata", enabled.replace(b"true", b"false")) + close, "must set"),
                ("not a boolean", part(b"metadata", enabled.replace(b"true", b"1")) + close, "must set"),
            ):
                with self.subTest(name=name):
                    body.write_bytes(data)
                    with self.assertRaisesRegex(UPLOAD.Failure, error):
                        UPLOAD.assert_upload_redaction(body, "api")

    def test_upload_fixture_preserves_complete_build_tree(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            source = base / "source"
            build = source / "workers/api/build"
            (build / "worker").mkdir(parents=True)
            files = {
                "worker/shim.mjs": b"export * from '../index.js';\n",
                "index.js": b"import wasm from './index_bg.wasm';\n",
                "index_bg.wasm": b"\x00asm\x01\x00\x00\x00",
            }
            for name, content in files.items():
                (build / name).write_bytes(content)
            manifest = source / UPLOAD.MANIFEST
            manifest.parent.mkdir(parents=True)
            manifest.write_text("worker = []\n")
            generators = (UPLOAD.PRIVATE_CONFIG, UPLOAD.PROGRAMMATIC_CONFIG)
            for generator in generators:
                (source / generator).write_bytes((ROOT / generator).read_bytes())
            with patch.object(UPLOAD, "ROOT", source):
                tree, wdir = UPLOAD.fixture(base, "api", "fixture")
            self.assertEqual(wdir, tree / "workers/api")
            self.assertEqual((tree / UPLOAD.MANIFEST).read_bytes(), manifest.read_bytes())
            for generator in generators:
                self.assertEqual((tree / generator).read_bytes(), (source / generator).read_bytes())
            for name, content in files.items():
                self.assertEqual((wdir / "build" / name).read_bytes(), content)

    def test_staging_prepares_and_builds_before_upload(self):
        text = (ROOT / ".github/workflows/deploy.yml").read_text()
        self.assertNotIn("cargo install", text)
        for worker in ("api", "mb", "ingest"):
            with self.subTest(worker=worker):
                section = job(text, f"staging-{worker}")
                items = steps(section)
                rust = next(i for i, s in enumerate(items) if "worker_rust_provenance.py rust" in s)
                install = next(i for i, s in enumerate(items) if "worker_tools.py install" in s)
                build = next(i for i, s in enumerate(items) if f"Build {worker} with canonical tools" in s)
                self.assertLess(rust, install)
                upload = next(i for i, s in enumerate(items) if "id: deploy\n" in s)
                first_credentials = next(i for i, s in enumerate(items) if "secrets.CLOUDFLARE_" in s)
                self.assertLess(install, build)
                self.assertLess(build, first_credentials)
                self.assertLess(build, upload)
                for step in (items[install], items[build]):
                    self.assertNotIn("secrets.", step)
                    self.assertNotIn("env:", step)
                    self.assertIn("if: steps.config.outputs.configured == 'true'", step)
                    if worker == "ingest":
                        self.assertIn("steps.config.outputs.enabled == 'true'", step)
                self.assertNotIn("    env:\n", section.split("    steps:\n", 1)[0])
                self.assertIn(f"working-directory: workers/{worker}", items[build])
                self.assertIn("set -euo pipefail", items[build])
                features = " --features encrypted-upload-caller" if worker == "api" else ""
                self.assertIn(BUILD + features + ' 2>&1 | tee', items[build])
                self.assertLess(items[build].index('cargo metadata --locked --format-version 1'),
                                items[build].index(BUILD))
                self.assertGreater(items[build].index('git diff --exit-code -- Cargo.lock'),
                                   items[build].index(BUILD))
                self.assertIn('worker_tools.py check-build "$RUNNER_TEMP/worker-', items[build])
                self.assertIn("command: deploy --env staging --var BUILD_SHA:", items[upload])
                generate = next(s for s in items if "name: Generate staging wrangler.toml" in s)
                self.assertNotIn("[build]", generate)
                self.assertNotIn("[env.staging.build]", generate)
                self.assertNotIn("worker-build", generate)
                self.assertNotIn("--no-build", items[upload])

    def test_committed_configs_keep_the_local_build_command(self):
        paths = subprocess.check_output(
            ["git", "ls-files", "-z", "--", ":(glob)**/wrangler*.toml*"], cwd=ROOT, text=True
        ).split("\0")
        for path in filter(None, paths):
            with self.subTest(path=path):
                config = tomllib.loads((ROOT / path).read_text())
                if path.startswith("workers/") and config.get("main") == "build/worker/shim.mjs":
                    self.assertEqual(config.get("build", {}).get("command"), BUILD)
                for scope in (config, *config.get("env", {}).values()):
                    command = scope.get("build", {}).get("command", "")
                    if "worker-build" in command:
                        self.assertEqual(command, BUILD)

    def test_release_builds_are_required_and_credential_free(self):
        text = (ROOT / ".github/workflows/ci.yml").read_text()
        section = job(text, "worker-release-builds")
        for forbidden in ("secrets.", "vars.", "environment:", "wrangler deploy", "--no-opt"):
            self.assertNotIn(forbidden, section)
        self.assertIn("permissions:\n      contents: read", section)
        self.assertIn("persist-credentials: false", section)
        self.assertIn("python3 -I .github/scripts/test_worker_tools.py", section)
        self.assertIn("python3 -I .github/scripts/test_worker_build_workflow.py", section)
        self.assertIn("worker_rust_provenance.py rust", section)
        self.assertLess(section.index("worker_rust_provenance.py rust"), section.index(BUILD))
        self.assertIn("worker_rust_provenance.py build-ledger", section)
        self.assertIn("run_ledger_tests()", section)
        self.assertIn("for worker in api mb ingest; do", section)
        self.assertIn(BUILD, section)
        self.assertLess(section.index('cargo metadata --locked --format-version 1'), section.index(BUILD))
        self.assertGreater(section.index('git diff --exit-code -- Cargo.lock'), section.index(BUILD))
        self.assertIn("worker_tools.py check-build", section)
        self.assertIn("set -euo pipefail", section)
        self.assertIn("worker-release-builds", job(text, "ci-ok"))
        self.assertIn("pnpm install --frozen-lockfile --ignore-scripts", section)
        self.assertIn("--config.minimumReleaseAge=4320", section)
        self.assertIn("check_worker_upload.py --wrangler", section)
        self.assertLess(section.index(BUILD), section.index("check_worker_upload.py --wrangler"))

    def test_release_legs_adopt_digest_checked_tools_built_once(self):
        import yaml

        jobs = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())["jobs"]
        tools, legs = jobs["worker-tools"], jobs["worker-release-builds"]
        self.assertIn("worker-tools", legs["needs"])
        self.assertEqual({"contents": "read"}, tools["permissions"])
        runs = [step.get("run", "") for step in tools["steps"]]
        self.assertEqual([i for i, r in enumerate(runs) if "worker_tools.py install" in r], [3, 4])
        self.assertIn("worker_rust_provenance.py rust", runs[1])
        self.assertIn("worker_tools.py install stream", runs[4])
        self.assertIn("tar --sort=name --mtime=@0", runs[5])
        self.assertEqual(tools["steps"][6]["with"]["retention-days"], 1)
        save = tools["steps"][7]
        self.assertIn("refs/heads/main", save["if"])
        self.assertIn("cache-hit != 'true'", save["if"])
        steps = {step.get("name"): step for step in legs["steps"]}
        self.assertNotIn("worker_tools.py install", str(legs["steps"]))
        self.assertNotIn("worker-tools-target", str(legs["steps"]))
        prepare = steps["Prepare canonical Worker tools"]
        download = legs["steps"][legs["steps"].index(prepare) - 1]
        self.assertEqual("${{ needs.worker-tools.outputs.artifact }}", download["with"]["name"])
        self.assertEqual("${{ needs.worker-tools.outputs.sha256 }}", prepare["env"]["TOOLS_SHA256"])
        run = prepare["run"]
        self.assertLess(run.index("sha256sum --check"), run.index("tar -xf"))
        self.assertLess(run.index("tar -xf"), run.index("worker_tools.py adopt"))
        self.assertIn("worker_tools.py adopt stream", steps["Prepare pinned Stream and Repair tools"]["run"])

    def test_rebalanced_fixtures_use_separate_outputs_and_keep_bundle_checks(self):
        import yaml

        workflow = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())
        workflow_steps = workflow["jobs"]["worker-release-builds"]["steps"]
        items = {step.get("name"): step for step in workflow_steps}
        exclusion = items["Exclude owned transport test entry points from release Wasm"]
        self.assertEqual("matrix.leg == 'bundles'", exclusion["if"])
        for contents, expected in ((b"\x00asm", 0), (b"\x00asm\x00owned-drive-ok:5", 1), (None, 1)):
            with self.subTest(contents=contents), tempfile.TemporaryDirectory() as root:
                bundle = Path(root) / "workers/api/build/index_bg.wasm"
                if contents is not None:
                    bundle.parent.mkdir(parents=True)
                    bundle.write_bytes(contents)
                result = subprocess.run(
                    ["bash", "-e", "-c", exclusion["run"]], cwd=root, capture_output=True, text=True, timeout=5,
                )
                self.assertEqual(expected, result.returncode, result.stdout + result.stderr)
        owned = items["Exercise owned transport in a separate test Worker"]
        boundary = items["Qualify the staging S3 boundary with disposable containers"]
        self.assertEqual("matrix.leg == 'boundary'", owned["if"])
        self.assertEqual(owned["if"], boundary["if"])
        self.assertLess(workflow_steps.index(boundary), workflow_steps.index(owned))
        self.assertIn('--out-dir "$bundle" -- --locked --features billing-owned-wasm-test', owned["run"])
        self.assertIn('OWNED_TEST_BUNDLE="$bundle"', owned["run"])
        self.assertNotIn("workers/api/build", owned["run"])
        sealed = items["Exercise fresh ledger build through sealed consumer (compatibility only)"]
        self.assertEqual("matrix.leg == 'trial'", sealed["if"])

    def test_first_launch_smoke_builds_use_matching_profiles(self):
        workflow = (ROOT / ".github/workflows/production-first-launch.yml").read_text()
        items = steps(job(workflow, "production"))

        def find_step(marker):
            matches = [index for index, step in enumerate(items) if marker in step]
            self.assertEqual(len(matches), 1, marker)
            return matches[0]

        api_install = find_step("worker_tools.py install\n")
        api_build = find_step("cd workers/api && worker-build")
        stream_install = find_step("worker_tools.py install stream\n")
        stream_build = find_step("working-directory: workers/stream")
        upload = find_step("Build and upload the private smoke versions without arming them")
        self.assertLess(api_install, api_build)
        self.assertLess(api_build, stream_install)
        self.assertLess(stream_install, stream_build)
        self.assertLess(stream_build, upload)
        for index in (api_install, api_build):
            self.assertIn("if: inputs.phase == 'api' || inputs.phase == 'smoke-prepare'\n", items[index])
        for index in (stream_install, stream_build):
            self.assertIn("if: inputs.phase == 'smoke-prepare'\n", items[index])
        self.assertIn(BUILD, items[stream_build])
        self.assertIn('check-build "$RUNNER_TEMP/worker-stream.log" stream', items[stream_build])

    def test_feature_arm_stream_build_uses_the_stream_profile(self):
        workflow = (ROOT / ".github/workflows/production-feature-arm.yml").read_text()
        items = steps(job(workflow, "production"))
        install, = [step for step in items if "Prepare pinned Stream tools" in step]
        build, = [step for step in items if "Build Stream with canonical tools" in step]
        self.assertIn("worker_tools.py install stream\n", install)
        self.assertIn('check-build "$RUNNER_TEMP/worker-stream.log" stream', build)
        for step in (install, build):
            self.assertIn("if: inputs.phase == 'stream-arm' || inputs.phase == 'stream-disarm'\n", step)

    def test_first_launch_smoke_recovery_has_separate_authority(self):
        workflow = (ROOT / ".github/workflows/production-first-launch.yml").read_text()
        preflight = job(workflow, "preflight")
        self.assertIn("if: inputs.phase == 'recover-smoke'", preflight)
        self.assertIn('"$GITHUB_RUN_ATTEMPT" == 1', preflight)
        self.assertIn('"$QUALIFY" == false', preflight)
        self.assertIn('"Run paired production smoke"', preflight)
        self.assertIn('"failure" or .conclusion == "cancelled"', preflight)

        production = job(workflow, "production")
        self.assertIn("environment: production", production)
        self.assertIn('"$ACCEPTED_MODE" == "$mode"', production)
        recovery, = [step for step in steps(production) if "production-smoke-run.mjs disarm" in step]
        self.assertIn("if: inputs.phase == 'recover-smoke'", recovery)
        self.assertIn("PRODUCTION_SMOKE_RUN_ID: ${{ inputs.production_smoke_run_id }}", recovery)
        self.assertNotIn("PRODUCTION_SMOKE_CLEANUP_", recovery)
        self.assertNotIn("PRODUCTION_ACCESS_", recovery)

    def test_wrangler_dry_runs_use_matching_profiles(self):
        import yaml

        workflow = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())
        workflow_steps = workflow["jobs"]["worker-release-builds"]["steps"]
        items = {step.get("name"): step for step in workflow_steps}
        transcode = items["Build Transcode through Wrangler dry-run"]
        prepare = items["Prepare pinned Stream and Repair tools"]
        build = items["Build Stream or Repair through Wrangler dry-run"]
        upload = items["Dry-run generated staging upload configs without rebuilding"]
        smoke = items["Exercise concurrent Rust span identity in real workerd"]
        relay = items["Exercise the Subsonic playback relay through the release Worker"]
        self.assertEqual("matrix.leg == 's3'", relay["if"])
        self.assertEqual("matrix.leg == 'bundles' || matrix.leg == 's3'", prepare["if"])
        self.assertEqual(prepare["if"], build["if"])
        self.assertEqual("matrix.leg == 'bundles'", upload["if"])
        self.assertEqual("${{ matrix.leg == 's3' && 'repair' || 'stream' }}", build["env"]["WORKER"])
        self.assertIn("worker_tools.py adopt stream", prepare["run"])
        for earlier, later in ((smoke, transcode), (relay, prepare), (prepare, build), (build, upload)):
            self.assertLess(workflow_steps.index(earlier), workflow_steps.index(later))
        for step in (transcode, build):
            self.assertIn("deploy --dry-run --containers-rollout=none", step["run"])
            self.assertIn('test "$(command -v worker-build)" = "${WASM_BINDGEN_BIN%/*}/worker-build"', step["run"])
            self.assertIn("worker-build --version", step["run"])
            self.assertIn("worker_tools.py check-build", step["run"])
        self.assertIn('cd "workers/$WORKER"', build["run"])
        self.assertIn('check-build "$RUNNER_TEMP/worker-$WORKER.log" "$WORKER"', build["run"])
        self.assertIn("git diff --exit-code -- Cargo.lock workers/repair/Cargo.lock", build["run"])
        self.assertIn("check_worker_upload.py --wrangler", upload["run"])

    def test_fixture_compiler_cache_is_scoped_to_disposable_builds(self):
        ci = job((ROOT / ".github/workflows/ci.yml").read_text(), "worker-release-builds")
        items = steps(ci)
        wrapped = [step for step in items if "RUSTC_WRAPPER" in step]
        self.assertEqual(len(wrapped), 5)
        for step in wrapped:
            self.assertIn("steps.fixture-compiler.outputs.wrapper", step)
            self.assertIn("cargo build --locked", step)
            self.assertRegex(step, r"(?m)^\s+if: matrix\.leg == '(ledger|s3|boundary|trial)'$")
            self.assertNotIn("GITHUB_ENV", step)
            self.assertNotIn("worker-build --release", step)
        self.assertNotIn("RUSTC_WRAPPER", ci.split("    steps:", 1)[0])
        setup = next(step for step in items if "id: fixture-compiler\n" in step)
        self.assertIn("if: matrix.leg != 'bundles'", setup)
        self.assertLess(setup.index("sha256sum --check"), setup.index("tar -xzf"))
        self.assertIn("install -m 755 .github/scripts/fixture-rustc-wrapper.sh", setup)
        self.assertIn(r"wrapper=%s/fixture-rustc-wrapper\ncompiler=%s/sccache\n", setup)
        restore = next(step for step in items if "id: fixture-compiler-cache" in step)
        save = next(step for step in items if "Save Wasm fixture compiler outputs" in step)
        self.assertIn("uses: actions/cache/restore@", restore)
        self.assertIn("uses: actions/cache/save@", save)
        self.assertIn("path: ${{ env.SCCACHE_DIR }}", restore)
        self.assertIn("path: ${{ env.SCCACHE_DIR }}", save)
        self.assertIn("key: ${{ steps.fixture-compiler-cache.outputs.cache-primary-key }}", save)
        self.assertIn("matrix.leg == 's3' &&", save)
        self.assertIn("github.event_name == 'push'", save)
        self.assertIn("github.ref == 'refs/heads/main' &&", save)
        self.assertIn("github.ref_protected &&", save)

    def test_postgres_worker_fixtures_install_locked_wrangler(self):
        import yaml

        workflow = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())
        worker_job = workflow["jobs"]["worker-release-builds"]
        workflow_steps = worker_job["steps"]
        bootstrap = next(step for step in workflow_steps if step.get("id") == "pnpm-setup")
        install = next(
            step for step in workflow_steps if step.get("name") == "Install locked upload CLI without lifecycle scripts"
        )
        self.assertNotIn("if", bootstrap)
        self.assertNotIn("if", install)
        self.assertLess(workflow_steps.index(bootstrap), workflow_steps.index(install))
        self.assertIn("pnpm install --frozen-lockfile --ignore-scripts", install["run"])
        postgres = worker_job["services"]["postgres"]
        self.assertEqual(
            "${{ contains(fromJSON('[\"bundles\",\"s3\",\"boundary\",\"trial\"]'), matrix.leg)",
            postgres["image"].split(" && ", 1)[0],
        )
        self.assertEqual(["5432:5432"], postgres["ports"])
        self.assertEqual("nntune_ci", postgres["env"]["POSTGRES_DB"])
        for script, leg in (("private_trial_cleanup_runner.cjs", "trial"), ("owned_socket_worker_smoke.py", "boundary")):
            fixture = next(step for step in workflow_steps if script in step.get("run", ""))
            self.assertEqual(f"matrix.leg == '{leg}'", fixture["if"])
            self.assertLess(workflow_steps.index(install), workflow_steps.index(fixture))

    def test_candidate_upload_uses_verified_preparation_outputs(self):
        ci = job((ROOT / ".github/workflows/ci.yml").read_text(), "worker-release-builds")
        items = steps(ci)
        node = next(step for step in items if "uses: actions/setup-node@" in step)
        self.assertIn("package-manager-cache: false", node)
        self.assertIn("matrix.leg != 'bundles' && 'pnpm'", node)
        dry_run = next(i for i, s in enumerate(items) if "check_worker_upload.py --wrangler" in s)
        prepare, upload = items[dry_run + 1:dry_run + 3]
        self.assertIn("id: api-candidate\n", prepare)
        self.assertIn("run: python3 -B ci/staging_api_candidate.py\n", prepare)
        self.assertIn("github.event_name == 'push'", prepare)
        self.assertIn("github.ref == 'refs/heads/main' && github.ref_protected", prepare)
        self.assertIn("github.run_attempt == 1", prepare)
        self.assertIn("if: steps.api-candidate.outcome == 'success'\n", upload)
        self.assertIn("uses: actions/upload-artifact@", upload)
        self.assertIn("name: ${{ steps.api-candidate.outputs.name }}\n", upload)
        self.assertIn("path: ${{ steps.api-candidate.outputs.path }}\n", upload)


    def test_production_web_upload_always_writes_the_rum_token(self):
        import yaml

        jobs = yaml.safe_load((ROOT / ".github/workflows/deploy-production.yml").read_text())["jobs"]
        [step] = [s for s in jobs["deploy-production"]["steps"]
                  if s.get("name") == "Upload reviewed production version without changing triggers"]
        self.assertEqual(step["env"]["RUM_TOKEN"], "${{ secrets.PRODUCTION_CF_WEB_ANALYTICS_TOKEN }}")
        self.assertNotIn("--arg", step["run"])  # The token reaches jq through its environment, never argv.
        with tempfile.TemporaryDirectory() as temp:
            stub = Path(temp, "npx")
            stub.write_text('#!/bin/bash\nwhile [ "$1" != --secrets-file ]; do shift; done\ncat "$2"\n')
            stub.chmod(0o755)
            for value, expected in (("", "off"), ("ab" * 16, "ab" * 16)):
                env = {"PATH": f"{temp}:/usr/bin:/bin", "RUNNER_TEMP": temp, "DEPLOY_SHA": "e" * 40,
                       "GITHUB_RUN_ID": "1", "GITHUB_RUN_ATTEMPT": "1", "RUM_TOKEN": value}
                result = subprocess.run(["bash", "-c", step["run"]], env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(json.loads(result.stdout), {"CF_WEB_ANALYTICS_TOKEN": expected})
            self.assertEqual(sorted(p.name for p in Path(temp).iterdir()), ["npx"])

if __name__ == "__main__":
    unittest.main()
