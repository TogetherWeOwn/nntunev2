import importlib.util
import itertools
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
from textwrap import dedent
import tomllib
from typing import NotRequired, TypedDict, cast
import unittest
from unittest.mock import Mock, patch

CONFIG_SPEC = importlib.util.spec_from_file_location(
    "staging_stream_config", Path(__file__).with_name("staging_stream_config.py"),
)
STREAM_CONFIG = importlib.util.module_from_spec(CONFIG_SPEC)
CONFIG_SPEC.loader.exec_module(STREAM_CONFIG)
TOOLS_SPEC = importlib.util.spec_from_file_location("worker_tools", Path(__file__).with_name("worker_tools.py"))
TOOLS = importlib.util.module_from_spec(TOOLS_SPEC)
TOOLS_SPEC.loader.exec_module(TOOLS)
WORKFLOW_SPEC = importlib.util.spec_from_file_location(
    "workflow_structure", Path(__file__).with_name("test_ci_pnpm_retry.py"),
)
WORKFLOW = importlib.util.module_from_spec(WORKFLOW_SPEC)
WORKFLOW_SPEC.loader.exec_module(WORKFLOW)

ROOT = Path(__file__).resolve().parents[2]
BUILD = "worker-build --release -- --locked"


DeployStep = TypedDict("DeployStep", {
    "name": str, "env": dict[str, str], "if": str, "run": str, "continue-on-error": NotRequired[bool],
    "uses": NotRequired[str], "with": dict[str, object],
})


class ProductionDeploy(TypedDict):
    env: dict[str, str]
    environment: dict[str, str]
    steps: list[DeployStep]


def job(text, name):
    match = re.search(rf"^  {re.escape(name)}:\n(.*?)(?=^  [\w-]+:|\Z)", text, re.M | re.S)
    if not match:
        raise AssertionError(f"missing job {name}")
    return match.group(1)


def steps(section: str) -> list[str]:
    return re.findall(r"^      - .*?(?=^      - |\Z)", section, re.M | re.S)


def expression(text, matrix):
    """The value of a GitHub expression that reads only the matrix. Any other one raises LookupError."""
    text = re.sub(r"\bmatrix\.([\w-]+)", lambda name: repr(matrix[name[1]]), re.sub(r"^\s*\$\{\{|\}\}\s*$", "", text))
    try:
        return eval(text.replace("&&", " and ").replace("||", " or ").strip(),
                    {"__builtins__": {}, "true": True, "false": False})
    except Exception as error:
        raise LookupError(text) from error


def fill(text, matrix):
    def value(match):
        try:
            return str(expression(match[1], matrix))
        except LookupError:
            return match[0]
    return re.sub(r"\$\{\{ *(.+?) *\}\}", value, str(text))


def worker_builds(workflow):
    """Yield (job, step name, Worker, tools installed in an earlier step) for every Worker build a workflow can run.

    A condition or a name that depends on more than the matrix is not known here. A build under such a condition
    counts, and an install does not. A build of an unknown Worker or with unknown tools is left out.
    """
    for name, job in workflow["jobs"].items():
        matrix = job.get("strategy", {}).get("matrix", {})
        matrix = matrix if isinstance(matrix, dict) else {}
        axes = {key: values for key, values in matrix.items() if isinstance(values, list) and key not in ("include", "exclude")}
        rows = [dict(zip(axes, row)) for row in itertools.product(*axes.values())] if axes else matrix.get("include", [{}])
        for row in rows:
            tools = None
            for step in job.get("steps", ()):
                try:
                    runs = expression(str(step.get("if", "True")), row)
                except LookupError:
                    runs = None
                if runs is not None and not runs:
                    continue
                run = fill(step.get("run", ""), row)
                env = {key: fill(value, row) for key, value in {**job.get("env", {}), **step.get("env", {})}.items()}

                def words(text):
                    variable = text.strip("${}")
                    loop = re.search(rf"\bfor {re.escape(variable)} in (.+?); do", run)
                    return (loop[1] if loop else env.get(variable, "$")).split() if text.startswith("$") else [text]

                if "$" not in (tools or "") and ("worker-build --release" in run or "deploy --dry-run" in run):
                    for folder in re.findall(r"""\bcd ["']?workers/([^\s"')]+)""", f"cd {step.get('working-directory', '')}\n{run}"):
                        for worker in words(folder):
                            if (ROOT / "workers" / worker / "Cargo.toml").is_file():
                                yield name, step.get("name"), worker, tools
                # worker_tools.py writes GITHUB_PATH, which only later steps read.
                for install in re.finditer(r"""worker_tools\.py install\b *["']?([^\s"';&|)]*)""", run):
                    tools = (" ".join(words(install[1])) or "ordinary") if runs else None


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

    def test_api_wrangler_example_requires_query_redaction(self):
        example = (ROOT / "workers/api/wrangler.toml.example").read_text()
        _, _, block = example.partition("# [env.staging.observability]\n")
        block = block.split("\n\n", 1)[0]
        observability = tomllib.loads("\n".join(line.removeprefix("# ") for line in block.splitlines()))
        self.assertIs(observability.get("redact_query_string"), True)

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
        with self.assertRaises(unknown):
            apply(env, Mock(side_effect=[identity, unavailable("provider-transport")]), lost)
        for refused in (unavailable("settings-auth-denied"), unknown("settings-unverified")):
            read = Mock(side_effect=[identity, echoed])
            with self.assertRaises(unavailable):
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
                    if reply is BrokenPipeError:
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
                                (None, ("Unavailable", "provider-transport"))):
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

        workflow = cast(dict[str, dict[str, ProductionDeploy]],
                        yaml.safe_load((ROOT / ".github/workflows/deploy-production.yml").read_text()))
        deploy = workflow["jobs"]["deploy"]
        # Must be read at step level so the production Environment variable is available,
        # with no default that would make a deleted variable look like a requested shutdown.
        self.assertNotIn("REQUEST_FULFILMENT_PRODUCTION_ENABLED", deploy["env"])
        # Leave import defaults unset so an unconfigured deploy starts no imports.
        for name in ("REQUEST_FULFILMENT_PRODUCTION_IMPORTS", "REQUEST_FULFILMENT_PRODUCTION_START_IMPORTS"):
            self.assertEqual(deploy["env"][name], f"${{{{ vars.{name} }}}}")
        steps = deploy["steps"]
        names = [step.get("name") for step in steps]
        at = {name: names.index(name) for name in (
            "Hold the API's Hyperdrive pool below its login limit",
            "Apply pending app migrations",
            "Deploy Stream and the API without touching their secrets",
            "Build the web Worker",
            "Apply and verify production query redaction",
            "Upload the web version and send it live",
            "Verify production serves this commit",
        )}
        self.assertEqual(sorted(at.values()), list(at.values()))
        workers = steps[at["Deploy Stream and the API without touching their secrets"]]
        self.assertEqual(workers["env"]["REQUEST_FULFILMENT_PRODUCTION_ENABLED"],
                         "${{ vars.REQUEST_FULFILMENT_PRODUCTION_ENABLED }}")
        token = "PRODUCTION_ACTIONS_ENVIRONMENTS_READ_TOKEN"
        self.assertEqual(deploy["environment"]["name"], "production")
        self.assertNotIn(token, deploy["env"])
        self.assertEqual(workers["env"][token], "${{ secrets.PRODUCTION_ACTIONS_ENVIRONMENTS_READ_TOKEN }}")
        run = workers["run"]
        guard = 'python3 -I ci/production_worker_state.py check "$state" nntune-api "$api"'
        self.assertIn(f'{token}="${token}" \\', run)
        self.assertLess(run.index(guard), run.index("wrangler deploy"))
        grants = steps[-1]
        self.assertEqual(grants["name"], "Apply request-fulfilment database grants")
        self.assertEqual(grants["if"], "steps.deploy-api.outputs.fulfilment-enabled == 'true'")
        self.assertIn("request_fulfilment_database.py production", grants["run"])
        self.assertEqual(grants["env"]["REQUEST_FULFILMENT_IMPORTS"], "${{ vars.REQUEST_FULFILMENT_PRODUCTION_IMPORTS }}")
        redact = steps[at["Apply and verify production query redaction"]]
        self.assertIn("python3 -I .github/scripts/production_web_redaction.py apply", redact["run"])
        self.assertIn("python3 -I .github/scripts/production_web_redaction.py\n", redact["run"])
        self.assertEqual(sum("production_web_redaction.py apply" in str(step.get("run")) for step in steps), 1)
        self.assertFalse([step["name"] for step in steps if "continue-on-error" in step])
        upload = steps[at["Upload the web version and send it live"]]
        site_tag = "ab" * 16
        gate = "\n".join(upload["run"].splitlines()[:3])
        for value, code in (("", 0), (site_tag, 0), (site_tag.upper(), 1), (site_tag[:-1], 1), ("off", 1),
                            ("$(id)" + site_tag, 1)):
            result = subprocess.run(["bash", "-e", "-c", gate], env={"PATH": "/usr/bin:/bin", "RUM_TOKEN": value},
                                    capture_output=True, text=True, timeout=10)
            self.assertEqual(result.returncode, code, value)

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
        self.assertIn("worker-release-builds", job(text, "check"))
        self.assertIn("pnpm install --frozen-lockfile --ignore-scripts", section)
        self.assertIn("--config.minimumReleaseAge=4320", section)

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

    def test_every_worker_is_built_with_the_tools_its_lockfile_needs(self):
        import yaml

        def fits(tools, worker):
            try:
                TOOLS.check_locks(TOOLS.select_profile(TOOLS.load_pins(), tools)[0], workers=(worker,))
            except ValueError:
                return False
            return True

        built = set()
        for path in sorted((ROOT / ".github/workflows").glob("*.yml")):
            for job_name, step, worker, tools in sorted(set(worker_builds(yaml.safe_load(path.read_text()))), key=str):
                built.add(worker)
                with self.subTest(job=f"{path.name}:{job_name}", step=step, worker=worker):
                    needs, = [other for other in ("ordinary", "stream") if fits(other, worker)]
                    self.assertTrue(tools and fits(tools, worker), "run `worker_tools.py install{}` in an earlier step, with no `if` or one that reads only the matrix".format(
                        "" if needs == "ordinary" else f" {needs}"))
        self.assertLessEqual({"api", "mb", "ingest", "stream", "repair", "transcode"}, built)

    def test_a_build_has_only_the_tools_that_an_earlier_step_installed(self):
        ordinary, stream_tools = (f"python3 -I .github/scripts/worker_tools.py install{name}\n" for name in ("", " stream"))
        stream = "cd workers/stream\nnpx wrangler deploy --dry-run\n"

        def tools(*runs):
            return [found[3] for found in worker_builds({"jobs": {"build": {"steps": [{"run": run} for run in runs]}}})]

        self.assertEqual(tools(stream_tools, stream), ["stream"])
        self.assertEqual(tools(ordinary, stream_tools, stream), ["stream"])
        self.assertEqual(tools(ordinary, stream_tools + stream, stream), ["ordinary", "stream"])
        self.assertEqual(tools(stream + stream_tools), [None])

    def test_an_install_counts_only_when_its_condition_is_known_to_hold(self):
        def tools(condition):
            install = {"run": "python3 -I .github/scripts/worker_tools.py install", "if": condition}
            build = {"run": 'cd "workers/$WORKER"\nworker-build --release', "env": {"WORKER": "${{ matrix.worker }}"}}
            matrix = {"worker": ["api", "mb"]}
            return dict(found[2:] for found in worker_builds(
                {"jobs": {"build": {"strategy": {"matrix": matrix}, "steps": [install, build]}}}))

        for condition in ("matrix.worker == 'api'", "${{ matrix.worker == 'api' }}", "${{matrix.worker == 'api' && true}}"):
            self.assertEqual(tools(condition), {"api": "ordinary", "mb": None}, condition)
        for condition in (False, "${{ false }}", "github.ref == 'x'", "${{ steps.cache.outputs.hit != 'true' }}"):
            self.assertEqual(tools(condition), {"api": None, "mb": None}, condition)
        self.assertEqual(tools("${{ true }}"), {"api": "ordinary", "mb": "ordinary"})

    def test_test_site_build_installs_canonical_tools_before_the_api_build(self):
        workflow = (ROOT / ".github/workflows/deploy-test-site.yml").read_text()
        items = steps(job(workflow, "build"))
        install, = [step for step in items if "worker_tools.py install\n" in step]
        build, = [step for step in items if "worker-build --release -- --locked" in step]
        self.assertLess(items.index(install), items.index(build))

    def test_wrangler_dry_runs_use_matching_profiles(self):
        import yaml

        workflow = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())
        workflow_steps = workflow["jobs"]["worker-release-builds"]["steps"]
        items = {step.get("name"): step for step in workflow_steps}
        transcode = items["Build Transcode through Wrangler dry-run"]
        prepare = items["Prepare pinned Stream and Repair tools"]
        build = items["Build Stream or Repair through Wrangler dry-run"]
        smoke = items["Exercise concurrent Rust span identity in real workerd"]
        self.assertEqual("matrix.leg == 'bundles' || matrix.leg == 's3'", prepare["if"])
        self.assertEqual(prepare["if"], build["if"])
        self.assertEqual("${{ matrix.leg == 's3' && 'repair' || 'stream' }}", build["env"]["WORKER"])
        self.assertIn("worker_tools.py install stream", prepare["run"])
        for earlier, later in ((smoke, transcode), (prepare, build)):
            self.assertLess(workflow_steps.index(earlier), workflow_steps.index(later))
        for step in (transcode, build):
            self.assertIn("deploy --dry-run --containers-rollout=none", step["run"])
            self.assertIn('test "$(command -v worker-build)" = "${WASM_BINDGEN_BIN%/*}/worker-build"', step["run"])
            self.assertIn("worker-build --version", step["run"])
            self.assertIn("worker_tools.py check-build", step["run"])
        self.assertIn('cd "workers/$WORKER"', build["run"])
        self.assertIn('check-build "$RUNNER_TEMP/worker-$WORKER.log" "$WORKER"', build["run"])
        self.assertIn("git diff --exit-code -- Cargo.lock workers/repair/Cargo.lock", build["run"])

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
        stack = '-C link-arg=-zstack-size=2097152'
        self.assertEqual(ci.count(stack), 1)
        upload = next(step for step in wrapped if stack in step)
        self.assertIn("if: matrix.leg == 'trial'", upload)
        self.assertIn(f'RUSTFLAGS="{stack}" RUSTC_WRAPPER="$FIXTURE_RUSTC_WRAPPER" cargo build --locked --lib', upload)
        self.assertIn("staging-body-wasm-test,encrypted-upload-caller", upload)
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
        postgres = next(step for step in workflow_steps if step.get("uses") == "./.github/actions/postgres")
        self.assertEqual("matrix.leg != 'ledger'", postgres["if"])
        self.assertNotIn("with", postgres)
        for script, leg in (("private_trial_cleanup_runner.cjs", "trial"), ("owned_socket_worker_smoke.py", "boundary")):
            fixture = next(step for step in workflow_steps if script in step.get("run", ""))
            self.assertEqual(f"matrix.leg == '{leg}'", fixture["if"])
            self.assertLess(workflow_steps.index(install), workflow_steps.index(fixture))

    def test_production_deploys_only_from_main(self):
        import yaml

        workflow = yaml.safe_load((ROOT / ".github/workflows/deploy-production.yml").read_text())
        self.assertEqual(workflow[True], {"workflow_dispatch": None})
        for name, spec in workflow["jobs"].items():
            self.assertIn("github.ref == 'refs/heads/main'", spec["if"], name)

    def test_preview_site_deploys_only_same_repository_prs(self):
        import yaml

        jobs = yaml.safe_load((ROOT / ".github/workflows/deploy-test-site.yml").read_text())["jobs"]
        self.assertIn("github.event.pull_request.head.repo.full_name == github.repository", jobs["build"]["if"])
        self.assertEqual(jobs["deploy"]["needs"], "build")

    def test_protected_web_deploy_requires_affinity_and_a_single_live_version(self):
        import yaml

        steps = yaml.safe_load((ROOT / ".github/workflows/deploy-production.yml").read_text())["jobs"]["deploy"]["steps"]
        check = next(step for step in steps if step.get("id") == "previous")
        with tempfile.TemporaryDirectory() as temp:
            for cmd, body in [("curl", 'cat >/dev/null; cat rules'),
                              ("npx", 'if [[ "$2" == deployments ]]; then cat live; else cat view; fi')]:
                stub = Path(temp, cmd)
                stub.write_text("#!/bin/bash\n" + body)
                stub.chmod(0o755)
            output = Path(temp, "out")
            env = {"PATH": f"{temp}:/usr/bin:/bin", "GITHUB_OUTPUT": str(output),
                   "PRODUCTION_ZONE_ID": "fixture", "CLOUDFLARE_API_TOKEN": ""}
            version = "11111111-1234-1234-1234-123456789abc"
            tag = "a" * 40
            headers = {"Cloudflare-Workers-Version-Key": {"operation": "set", "expression": "ip.src"}}
            rule = {"enabled": True, "expression": 'http.host eq "nntune.com"', "action_parameters": {"headers": headers}}
            for rules, percent, protected, ok in [([rule], 100, "admin", True), ([rule], 100, "off", True),
                                                  ([], 100, "on", False), ([rule, rule], 100, "on", False),
                                                  ([dict(rule, expression="true")], 100, "on", False),
                                                  ([rule], 90, "on", False)]:
                output.write_text("")
                Path(temp, "rules").write_text(json.dumps({"result": {"rules": rules}}))
                Path(temp, "live").write_text(json.dumps({"versions": [{"version_id": version, "percentage": percent}]}))
                Path(temp, "view").write_text(json.dumps({"resources": {"bindings": [
                    {"name": "PROTECTED_PLAYER", "text": protected}]}, "annotations": {"workers/tag": tag, "workers/message": "c" * 64 + "-42-1"}}))
                result = subprocess.run(["bash", "-c", check["run"]], env=env, cwd=temp, capture_output=True)
                self.assertEqual(result.returncode == 0, ok)
                if percent == 90:
                    self.assertIn(b"Inspect production traffic", result.stdout)
                if ok:
                    self.assertEqual(output.read_text(), f"version={version}\n" + ("" if protected == "off" else f"snapshot={tag}-42-1\ndigest={'c' * 64}\n"))

            Path(temp, "live").write_text(json.dumps({"versions": [{"version_id": version, "percentage": 100}]}))
            for message in (None, "c" * 64, "c" * 64 + "-42-x", "c" * 63 + "-42-1"):
                Path(temp, "view").write_text(json.dumps({"resources": {"bindings": [
                    {"name": "PROTECTED_PLAYER", "text": "on"}]},
                    "annotations": {"workers/tag": tag, "workers/message": message}}))
                result = subprocess.run(["bash", "-c", check["run"]], env=env, cwd=temp, capture_output=True)
                self.assertNotEqual(result.returncode, 0)

            for invalid_tag in ("release", tag + "-42-1", tag.upper()):
                with self.subTest(tag=invalid_tag):
                    Path(temp, "view").write_text(json.dumps({"resources": {"bindings": [
                        {"name": "PROTECTED_PLAYER", "text": "on"}]},
                        "annotations": {"workers/tag": invalid_tag, "workers/message": "c" * 64 + "-42-1"}}))
                    result = subprocess.run(["bash", "-c", check["run"]], env=env, cwd=temp, capture_output=True)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(b"invalid workers/tag", result.stdout)

    def test_protected_web_deploy_uses_run_specific_snapshot_cache_keys(self):
        import yaml

        workflow = cast(dict[str, dict[str, ProductionDeploy]],
                        yaml.safe_load((ROOT / ".github/workflows/deploy-production.yml").read_text()))
        steps = workflow["jobs"]["deploy"]["steps"]
        for action, expected in (
            ("restore", "web-assets-${{ steps.previous.outputs.snapshot }}"),
            ("save", "web-assets-${{ github.sha }}-${{ github.run_id }}-${{ github.run_attempt }}"),
        ):
            with self.subTest(action=action):
                [step] = [step for step in steps if step.get("uses", "").startswith(f"actions/cache/{action}@")]
                self.assertEqual(step["with"].get("key"), expected)

    def test_protected_web_canary_keeps_signal_and_command_limits(self):
        import yaml

        workflow = cast(dict[str, dict[str, ProductionDeploy]],
                        yaml.safe_load((ROOT / ".github/workflows/deploy-production.yml").read_text()))
        steps = workflow["jobs"]["deploy"]["steps"]
        [upload] = [step["run"] for step in steps if step.get("name") == "Upload the web version and send it live"]
        for command in (
            """trap 'trap "" INT TERM; exit 1' INT TERM""",
            'timeout -k 0.25s "$1" npx wrangler deployments status --env production --json |',
            'traffic=$(web_traffic 1s) || traffic=unavailable',
            'if timeout -k 0.25s 2s npx wrangler versions deploy "$PREVIOUS_VERSION@100%" --env production --yes; then',
            'timeout -k 1s 120s env -i PATH="$PATH" HOME="$HOME" PLAYER_SHA="$DEPLOY_SHA"',
            'if ! traffic=$(web_traffic 20s) || [[ "$traffic" != canary ]]; then',
        ):
            with self.subTest(command=command):
                self.assertTrue(any(line.strip().startswith(command) for line in upload.splitlines()), command)

    def test_protected_web_deploy_carries_only_the_previous_immutable_generation(self):
        import yaml

        workflow = cast(dict[str, dict[str, ProductionDeploy]],
                        yaml.safe_load((ROOT / ".github/workflows/deploy-production.yml").read_text()))
        steps = workflow["jobs"]["deploy"]["steps"]
        carry = next(step for step in steps if step.get("name", "").startswith("Carry one generation"))
        verify = next(step for step in steps if step.get("name", "").startswith("Require the exact"))
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp, "apps/web/.svelte-kit/cloudflare")
            cache = Path(temp, ".web-assets")
            output = Path(temp, "out")
            env = {"GITHUB_WORKSPACE": str(ROOT), "GITHUB_OUTPUT": str(output), "EXACT_HIT": "true"}

            def build(name):
                chunks = root / "_app/immutable"
                chunks.mkdir(parents=True)
                (chunks / f"{name}.js").write_text(name)
                (chunks / "common.js").write_text("common")
                shutil.copytree(ROOT / "apps/web/static/player-engine", root / "player-engine")
                subprocess.run(["bash", "-c", carry["run"]], cwd=temp, env=env, check=True)

            build("old")
            env["EXPECTED_DIGEST"] = output.read_text().strip().split("=")[1]
            archive = shutil.make_archive(str(Path(temp, "snapshot")), "gztar", cache)
            current = json.loads((cache / "player-engine/current.json").read_text())
            for case in ("empty", "empty-chunk", "legacy-only", "missing-chunk", "corrupt", "rewritten", "extra", "prefix", "valid"):
                with self.subTest(case=case):
                    shutil.rmtree(cache)
                    shutil.unpack_archive(archive, cache, filter="data")
                    chunk = cache / "_app/immutable/old.js"
                    if case == "empty":
                        for path in cache.rglob("*"):
                            if path.is_file() and path.name != "checksums.json":
                                path.write_bytes(b"")
                    elif case == "empty-chunk":
                        chunk.write_bytes(b"")
                    elif case == "legacy-only":
                        (cache / "player-engine" / current["wasm"]).unlink()
                    elif case == "missing-chunk":
                        chunk.unlink()
                    elif case == "corrupt":
                        (cache / "player-engine" / current["worklet"]).write_bytes(b"bad")
                    elif case == "rewritten":
                        chunk.write_bytes(b"bad")
                        (cache / "checksums.json").unlink()
                        subprocess.run([sys.executable, ROOT / ".github/scripts/web_asset_snapshot.py", "create", cache],
                                       capture_output=True, check=True)
                    elif case == "extra":
                        (cache / "unrelated").write_text("bad")
                    result = subprocess.run(["bash", "-c", verify["run"]], cwd=temp, capture_output=True,
                                            env={**env, "EXACT_HIT": "false" if case == "prefix" else "true"})
                    self.assertEqual(result.returncode == 0, case == "valid", result.stderr)
            shutil.rmtree(root)
            env["PREVIOUS_DIGEST"] = env["EXPECTED_DIGEST"]
            build("new")
            self.assertEqual((root / "_app/immutable/old.js").read_text(), "old")
            self.assertEqual((root / "_app/immutable/new.js").read_text(), "new")
            self.assertFalse((root / "checksums.json").exists())
            self.assertFalse((cache / "_app/immutable/old.js").exists())

    def test_production_web_upload_always_writes_the_rum_token(self):
        import yaml

        jobs = yaml.safe_load((ROOT / ".github/workflows/deploy-production.yml").read_text())["jobs"]
        [step] = [s for s in jobs["deploy"]["steps"]
                  if s.get("name") == "Upload the web version and send it live"]
        self.assertEqual(step["env"]["RUM_TOKEN"], "${{ secrets.PRODUCTION_CF_WEB_ANALYTICS_TOKEN }}")
        self.assertNotIn("--arg", step["run"])
        with tempfile.TemporaryDirectory() as temp:
            stub = Path(temp, "npx")
            stub.write_text(
                '#!/bin/bash\n'
                'if [[ "$2 $3" == "versions deploy" ]]; then echo "$*" >> "$RUNNER_TEMP/deploy"; fi\n'
                'if [[ "$2 $3" == "deployments status" ]]; then\n'
                '  if [[ "$FAULT" == status && ! -f "$RUNNER_TEMP/lost" ]]; then touch "$RUNNER_TEMP/lost"; exit 1; fi\n'
                '  cat "$RUNNER_TEMP/split"\n'
                'fi\n'
                'if [[ "$2 $3" == "versions deploy" && ! -f "$RUNNER_TEMP/lost" ]]; then\n'
                '  case "$FAULT:$4" in split:*@90%|promote:1234*@100%|restore:1111*@100%) touch "$RUNNER_TEMP/lost"; exit 1;; esac\n'
                'fi\n'
                'if [[ "$2 $3" == "versions upload" ]]; then\n'
                '  echo "$*" > "$STUB_ARGS"\n'
                '  while [ "$1" != --secrets-file ]; do shift; done\n'
                '  cp "$2" "$STUB_SECRETS"\n'
                '  echo "Worker Version ID: 12345678-1234-1234-1234-123456789abc"\n'
                'fi\n'
            )
            stub.chmod(0o755)
            previous = "11111111-1234-1234-1234-123456789abc"
            candidate = "12345678-1234-1234-1234-123456789abc"
            split = Path(temp, "split")
            split.write_text(json.dumps({"versions": [{"version_id": previous, "percentage": 90},
                                                       {"version_id": candidate, "percentage": 10}]}))
            probe = Path(temp, "node")
            probe.write_text("""#!/bin/bash
set -eu
[[ "$1" == tests/player-engine/member-probe.mjs && "$(cat)" == fixture ]]
mode=$(cat "$HOME/mode")
[[ "$mode" != missing ]] || exit 0
status=0
if [[ "$mode" == failed ]]; then status=1; mode=.; fi
jq -n '{sha:env.PLAYER_SHA, version:env.PLAYER_CANDIDATE, measured:(now*1000),
        member:{tab:env.PLAYER_TAB,protocol:3,pieces:[0,1,2]}, pos:22000, samples:925696, rms:0.34, silence:1}' | jq "$mode" > "$PLAYER_EVIDENCE"
exit "$status"
""")
            probe.chmod(0o755)
            mode = Path(temp, "mode")
            mode.write_text(".")
            deploy = Path(temp, "deploy")
            secrets = Path(temp, "web-secrets-seen.json")
            for value, expected in (("", "off"), ("ab" * 16, "ab" * 16)):
                env = {"PATH": f"{temp}:/usr/bin:/bin", "RUNNER_TEMP": temp, "DEPLOY_SHA": "e" * 40,
                       "GITHUB_RUN_ID": "1", "GITHUB_RUN_ATTEMPT": "1", "RUM_TOKEN": value, "STUB_SECRETS": str(secrets)}
                result = subprocess.run(["bash", "-c", step["run"]], env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(json.loads(secrets.read_text()), {"CF_WEB_ANALYTICS_TOKEN": expected})
            args = Path(temp, "web-args-seen.txt")
            for value, expected in (("", "off"), ("false", "off"), ("off", "off"), ("admin", "admin"), ("on", "on"), ("true", None)):
                env = {"PATH": f"{temp}:/usr/bin:/bin", "RUNNER_TEMP": temp, "DEPLOY_SHA": "e" * 40, "GITHUB_RUN_ID": "1",
                       "GITHUB_RUN_ATTEMPT": "1", "PROTECTED_PLAYER_PRODUCTION": value, "STUB_SECRETS": str(secrets),
                       "STUB_ARGS": str(args)}
                env.update(PREVIOUS_VERSION=previous, HOME=temp, ASSET_DIGEST="c" * 64, PROBE_SESSION="fixture", PROBE_TRACK="track")
                deploy.unlink(missing_ok=True)
                args.unlink(missing_ok=True)
                result = subprocess.run(["bash", "-c", step["run"]], env=env, capture_output=True, text=True)
                if expected is None:
                    self.assertNotEqual(result.returncode, 0)
                    self.assertFalse(args.exists())
                else:
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIn(f"--var PROTECTED_PLAYER:{expected} ", args.read_text())
                    calls = deploy.read_text().splitlines()
                    self.assertIn("12345678-1234-1234-1234-123456789abc@100%", calls[-1])
                    if expected == "off":
                        self.assertEqual(len(calls), 1)
                    else:
                        self.assertEqual(len(calls), 2)
                        self.assertIn("--message " + "c" * 64 + "-1-1 ", args.read_text())
                        self.assertIn("--tag " + env["DEPLOY_SHA"], args.read_text())
                        self.assertIn(env["PREVIOUS_VERSION"] + "@90% 12345678-1234-1234-1234-123456789abc@10%", calls[0])
            env["PROTECTED_PLAYER_PRODUCTION"] = "admin"
            synthetic = "del(.member) | . + {before:2,fetched:[1,2],renewal:{protocol:2,rms:0.3},replacement:{protocol:3,rms:0.3}}"
            for fault in [synthetic, "del(.member)", "failed", "missing", ".measured -= 120000", ".measured += 120000", '.sha = "other"',
                          '.version = "old"', ".silence = 128", ".rms = 0", ".member.pieces = [0]", ".member.protocol = 2", '.member.tab = "stale"',
                          "del(.samples)", ".,.", "error(1)"]:
                with self.subTest(fault=fault):
                    mode.write_text(fault)
                    deploy.unlink(missing_ok=True)
                    result = subprocess.run(["bash", "-c", step["run"]], env=env, capture_output=True)
                    self.assertNotEqual(result.returncode, 0)
                    calls = deploy.read_text().splitlines()
                    self.assertEqual(len(calls), 2)
                    self.assertIn(previous + "@100%", calls[-1])
                    self.assertNotIn(candidate + "@100%", deploy.read_text())
            for fault in ("status", "split", "restore", "promote"):
                with self.subTest(interruption=fault):
                    mode.write_text("failed" if fault in ("status", "restore") else ".")
                    deploy.unlink()
                    Path(temp, "lost").unlink(missing_ok=True)
                    result = subprocess.run(["bash", "-c", step["run"]], env={**env, "FAULT": fault}, capture_output=True)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertTrue(Path(temp, "lost").exists())
                    self.assertIn(previous + "@100%", deploy.read_text().splitlines()[-1])
                    self.assertEqual(deploy.read_text().count(previous + "@100%"), 2 if fault == "restore" else 1)
                    self.assertFalse(Path(temp, "web-secrets.json").exists())
            mode.write_text(".")
            for versions in ([], [{"version_id": candidate, "percentage": 100}],
                             [{"version_id": previous, "percentage": 90}, {"version_id": "other", "percentage": 10}]):
                split.write_text(json.dumps({"versions": versions}))
                deploy.unlink()
                result = subprocess.run(["bash", "-c", step["run"]], env=env, capture_output=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertNotIn("@100%", deploy.read_text())
                self.assertIn(b"Inspect production traffic", result.stdout)
                self.assertFalse(Path(temp, "web-secrets.json").exists())

    def test_production_web_upload_passes_every_setting_the_site_reads(self):
        import yaml

        # Empty means the page's own origin, and only a PR preview names a test origin.
        unset = {"PUBLIC_API_BASE_URL", "TEST_SITE_ORIGIN"}
        _, *entries = re.split(r"^\t([A-Z][A-Z0-9_]*): \{", (ROOT / "apps/web/src/env.ts").read_text(), flags=re.M)
        declared = dict(zip(entries[::2], entries[1::2], strict=True))
        self.assertIn("PUBLIC_BROWSER_PLAYBACK", declared)
        static = {name for name, options in declared.items() if re.search(r"\bstatic: true\b", options)}
        job = yaml.safe_load((ROOT / ".github/workflows/deploy-production.yml").read_text())["jobs"]["deploy"]
        [upload] = [step for step in job["steps"] if "wrangler versions upload" in step.get("run", "")]
        [build] = [step for step in job["steps"] if step.get("run") == "pnpm build"]
        with tempfile.TemporaryDirectory() as temp:
            stub = Path(temp, "npx")
            stub.write_text('#!/bin/bash\n[[ "$3" == upload ]] || exit 0\nprintf "%s\\n" "$@" > "$RUNNER_TEMP/args"\n'
                            'while [ "$1" != --secrets-file ]; do shift; done\ncp "$2" "$RUNNER_TEMP/secrets"\n'
                            'echo "Worker Version ID: 12345678-1234-1234-1234-123456789abc"\n')
            stub.chmod(0o755)
            # GitHub gives a step an empty string for each variable and secret that is not set.
            env = {**dict.fromkeys([*job["env"], *upload["env"]], ""), "PATH": f"{temp}:/usr/bin:/bin", "RUNNER_TEMP": temp,
                   "DEPLOY_SHA": "e" * 40, "GITHUB_RUN_ID": "1", "GITHUB_RUN_ATTEMPT": "1"}
            result = subprocess.run(["bash", "-c", upload["run"]], env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            live = set(re.findall(r"^--var\n([A-Z0-9_]+):", Path(temp, "args").read_text(), re.M))
            live |= json.loads(Path(temp, "secrets").read_text()).keys()
        production = tomllib.loads((ROOT / "apps/web/wrangler.toml").read_text())["env"]["production"]
        live |= production.get("vars", {}).keys() | {service["binding"] for service in production["services"]}
        self.assertEqual(
            sorted((declared.keys() - static - live - unset) | (static - build["env"].keys())), [],
            "apps/web/src/env.ts declares these, but the production site never gets them. SvelteKit reads them from the "
            "live Worker, so add `--var NAME:value` to `wrangler versions upload` in deploy-production.yml. The env of "
            "`pnpm build` reaches only one with `static: true`. If production must leave one unset, add it to `unset` here.")


if __name__ == "__main__":
    unittest.main()
