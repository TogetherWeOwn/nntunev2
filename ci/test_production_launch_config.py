import importlib.util
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from typing import TYPE_CHECKING, Protocol, cast

if TYPE_CHECKING:
    from production_worker_state import WorkerConfig
else:
    state_spec = importlib.util.spec_from_file_location(
        "production_worker_state", Path(__file__).with_name("production_worker_state.py")
    )
    if state_spec is None or state_spec.loader is None:
        raise ImportError("Cannot load production_worker_state")
    state = importlib.util.module_from_spec(state_spec)
    state_spec.loader.exec_module(state)
    WorkerConfig = state.WorkerConfig


spec = importlib.util.spec_from_file_location(
    "production_launch_config", Path(__file__).with_name("production-launch-config.py")
)
launch = importlib.util.module_from_spec(spec)
spec.loader.exec_module(launch)

class ApiRenderer(Protocol):
    def api_config(self, env: dict[str, str], *, verified_hyperdrive_ids: tuple[str, ...]) -> WorkerConfig: ...


APP_DB = "a" * 32
MB_DB = "b" * 32
BASE = {
    "DEPLOY_SHA": "c" * 40,
    "PRODUCTION_API_HYPERDRIVE_ID": APP_DB,
    "PRODUCTION_INVITES_REQUIRED": "true",
}
KOFRA = {
    "KOFRA_S3_ENDPOINT": "https://s3.kofra.app",
    "KOFRA_S3_REGION": "auto",
    "KOFRA_S3_BUCKET": "nntune-prod",
    "KOFRA_S3_RO_SECRET_ACCESS_KEY": "synthetic-omitted-secret",
}
import base64 as _b64
import hashlib as _hashlib
import hmac as _hmac

PEPPER = "W1tb" * 11
BEARER = "ntk_" + "K" * 43
HMAC = _hmac.new(_b64.urlsafe_b64decode(PEPPER), BEARER.encode(), _hashlib.sha256).hexdigest()
POLICY = ('{"environment":"00000000-0000-4000-8000-000000000001","library":"00000000-0000-4000-8000-000000000002",'
          '"configuration":"00000000-0000-4000-8000-000000000003","root_version":"00000000-0000-4000-8000-000000000004",'
          '"credentials":[{"id":"fixture_credential","hmac_sha256":"' + HMAC + '"}]}')
INGEST = {
    "PRODUCTION_PROGRAMMATIC_INGEST_POLICY": POLICY, "PRODUCTION_PROGRAMMATIC_INGEST_MEDIA_ROOT": "3b" * 32,
    "PRODUCTION_DATABASE_OID": "24680", "PRODUCTION_NATIVE_REST_PEPPER_BASE64": PEPPER,
    "PRODUCTION_PROGRAMMATIC_INGEST_SMOKE_BEARER": BEARER,
    "PRODUCTION_NATIVE_REST_PEPPER_VERSION": "1",
    "PRODUCTION_PROGRAMMATIC_INGEST_SEED": (
        '{"environment":"00000000-0000-4000-8000-000000000001","library":"00000000-0000-4000-8000-000000000002",'
        '"user_id":"owner","credential_id":"fixture_credential","key_prefix":"ntk_fixture",'
        '"key_hmac":"' + HMAC + '","pepper_version":"1","expires_at":"1800000000"}'),
}
PLAYBACK = {f"PRIVATE_PLAYBACK_PRODUCTION_{name}": f"00000000-0000-4000-8000-00000000000{index}"
            for index, name in enumerate(("ENVIRONMENT", "LIBRARY", "S3_CONFIGURATION", "ROOT_VERSION"), 1)}
PLAYBACK["PRIVATE_PLAYBACK_PRODUCTION_LIBRARY"] = "00000000-0000-4000-8000-000000000005"
PLAYBACK_SECRETS = {"PRODUCTION_PRIVATE_PLAYBACK_ROOT_KEY": "3b" * 32,
                    "PRODUCTION_PRIVATE_PLAYBACK_CUSTODY_SECRET": "synthetic-custody-" + "k" * 20,
                    "PRODUCTION_PLAY_GRANT_SECRET": "synthetic-grant-" + "g" * 20,
                    "PRODUCTION_METER_SINK_SECRET": "synthetic-meter-" + "m" * 20,
                    "PRODUCTION_PRIVATE_LISTENING_COHORT":
                        '{"owner_user_id":"owner-1","invite_ids":[7],"expires_at":4102444800}'}
COHORT = '{"expires_at":4102444800,"invite_ids":[7],"owner_user_id":"owner-1"}'
CUSTODY = {"PRIVATE_PLAYBACK_ROOT_KEY": "3b" * 32,
           "PRIVATE_PLAYBACK_CUSTODY_SECRET": "synthetic-custody-" + "k" * 20,
           "PLAY_GRANT_SECRET": "synthetic-grant-" + "g" * 20,
           "METER_SINK_SECRET": "synthetic-meter-" + "m" * 20}


class ProductionLaunchConfig(unittest.TestCase):
    def test_playback_vars_reuse_a_supplied_custody_fingerprint_without_the_secrets(self):
        env = BASE | KOFRA | PLAYBACK | {"PRIVATE_PLAYBACK_PRODUCTION_ENABLED": "true"}
        pinned = "ab" * 32
        self.assertEqual(launch.private_playback(env | {"PRIVATE_PLAYBACK_PRODUCTION_CUSTODY_FINGERPRINT": pinned})
                         ["PRIVATE_PLAYBACK_CUSTODY_FINGERPRINT"], pinned)
        with self.assertRaisesRegex(ValueError, "CUSTODY_FINGERPRINT"):
            launch.private_playback(env | {"PRIVATE_PLAYBACK_PRODUCTION_CUSTODY_FINGERPRINT": "short"})

    def test_request_fulfilment_requires_separate_verified_bindings(self):
        auth, writer, fulfilment = ("d" * 32, "e" * 32, "f" * 32)
        bindings = (APP_DB, MB_DB, auth, writer, fulfilment)
        env = BASE | KOFRA | PLAYBACK | PLAYBACK_SECRETS | {
            "PROGRAMMATIC_INGEST_PRODUCTION_ENABLED": "true",
            "PRIVATE_PLAYBACK_PRODUCTION_ENABLED": "true",
            "REQUEST_FULFILMENT_PRODUCTION_ENABLED": "true",
            "PRODUCTION_MB_HYPERDRIVE_ID": MB_DB,
            "PRODUCTION_PROGRAMMATIC_INGEST_AUTH_DB_ID": auth,
            "PRODUCTION_PROGRAMMATIC_INGEST_WRITER_DB_ID": writer,
            "PRODUCTION_REQUEST_FULFILMENT_DB_ID": fulfilment,
        }
        rendered = launch.api_config(env, verified_hyperdrive_ids=bindings)
        self.assertEqual(rendered["vars"]["REQUEST_FULFILMENT_ENABLED"], "1")
        self.assertEqual(rendered["vars"]["MUSIC_SOURCE_MAX_CONCURRENT_JOBS"], "4")
        self.assertNotIn("SERVICE_ACCOUNT_MONTHLY_REQUESTS", rendered["vars"])
        for value in ("-1", "5000", "1000000"):
            capped = launch.api_config(env | {"SERVICE_ACCOUNT_MONTHLY_REQUESTS": value}, verified_hyperdrive_ids=bindings)
            self.assertEqual(capped["vars"]["SERVICE_ACCOUNT_MONTHLY_REQUESTS"], value)
        for value in ("many", "1000001"):
            with self.assertRaises(ValueError):
                launch.api_config(env | {"SERVICE_ACCOUNT_MONTHLY_REQUESTS": value}, verified_hyperdrive_ids=bindings)
        self.assertEqual(rendered["triggers"]["crons"], ["*/5 * * * *"])
        self.assertEqual(rendered["placement"], {"region": "aws:us-east-1"})
        self.assertIn({"binding": "READY_CHECK", "service": "nntune-api",
                       "props": {"ready_check": True}}, rendered["services"])
        self.assertEqual(rendered["limits"], {"cpu_ms": 300000})
        for key in ("PRODUCTION_MB_HYPERDRIVE_ID",
                    "PRIVATE_PLAYBACK_PRODUCTION_ENABLED", "PROGRAMMATIC_INGEST_PRODUCTION_ENABLED"):
            with self.subTest(key=key), self.assertRaises(ValueError):
                launch.api_config(env | {key: ""}, verified_hyperdrive_ids=bindings)
        with self.assertRaises(ValueError):
            launch.api_config(env, verified_hyperdrive_ids=bindings[:-1])
        placement = env | {"PRODUCTION_MB_PLACEMENT_HYPERDRIVE_ID": "9" * 32}
        self.assertEqual(launch.api_config(env | {"PRODUCTION_MB_PLACEMENT_HYPERDRIVE_ID": ""},
                                           verified_hyperdrive_ids=bindings), rendered)
        self.assertEqual(launch.api_config(placement, verified_hyperdrive_ids=(*bindings, "9" * 32))["hyperdrive"],
                         [*rendered["hyperdrive"], {"binding": "MB_PLACEMENT_DB", "id": "9" * 32}])
        for wrong, verified in (("9" * 32, bindings), (MB_DB, bindings), (APP_DB, bindings), ("9" * 31, bindings)):
            with self.subTest(wrong=wrong), self.assertRaises(ValueError):
                launch.api_config(placement | {"PRODUCTION_MB_PLACEMENT_HYPERDRIVE_ID": wrong},
                                  verified_hyperdrive_ids=verified)
        renderer = cast(ApiRenderer, launch)
        record = env | {"PRODUCTION_SOURCE_RECORD_HYPERDRIVE_ID": "7" * 32}
        for arm, verified in (("true", bindings), ("false", bindings[:-1])):
            with self.subTest(arm=arm):
                recorded = renderer.api_config(record | {"REQUEST_FULFILMENT_PRODUCTION_ENABLED": arm},
                                             verified_hyperdrive_ids=(*verified, "7" * 32))
                self.assertIn({"binding": "SOURCE_RECORD", "id": "7" * 32}, recorded.get("hyperdrive", []))
                self.assertEqual(recorded.get("triggers", {}).get("crons"), ["*/5 * * * *"])
        with self.assertRaises(ValueError):
            renderer.api_config(env | {"PRODUCTION_SOURCE_RECORD_HYPERDRIVE_ID": APP_DB}, verified_hyperdrive_ids=bindings)
        fixture = env | {"REQUEST_FULFILMENT_PRODUCTION_ENABLED": "false", "MUSIC_P1_PRODUCTION_FIXTURE_ENABLED": "true"}
        self.assertNotIn("MB_PLACEMENT_DB", json.dumps(launch.api_config(
            fixture | {"PRODUCTION_MB_PLACEMENT_HYPERDRIVE_ID": "9" * 32}, verified_hyperdrive_ids=bindings)))
        fixture_config = launch.api_config(fixture, verified_hyperdrive_ids=bindings)
        self.assertEqual(fixture_config["triggers"]["crons"], [])
        self.assertNotIn("limits", fixture_config)
        self.assertNotIn("READY_CHECK", [s["binding"] for s in fixture_config["services"]])
        with self.assertRaises(ValueError):
            launch.api_config(fixture | {"REQUEST_FULFILMENT_PRODUCTION_ENABLED": "true"}, verified_hyperdrive_ids=bindings)
        start, rights = "REQUEST_FULFILMENT_PRODUCTION_START_IMPORTS", "REQUEST_FULFILMENT_PRODUCTION_IMPORTS"
        paused = launch.api_config(placement, verified_hyperdrive_ids=(*bindings, "9" * 32))
        self.assertNotIn("REQUEST_FULFILMENT_START_IMPORTS", paused["vars"])
        for settings in ({start: ""}, {start: "false"}, {rights: "true"}, {start: "false", rights: "true"}):
            with self.subTest(settings=settings):
                self.assertEqual(launch.api_config(placement | settings, verified_hyperdrive_ids=(*bindings, "9" * 32)), paused)
        opted = placement | {start: "true", rights: "true"}
        self.assertEqual(launch.api_config(opted, verified_hyperdrive_ids=(*bindings, "9" * 32)),
                         paused | {"vars": paused["vars"] | {"REQUEST_FULFILMENT_START_IMPORTS": "1"}})
        for wrong in ({rights: ""}, {rights: "false"}, {start: "1"}, {start: "TRUE"}, {start: "false", rights: "yes"}):
            with self.subTest(wrong=wrong), self.assertRaises(ValueError):
                launch.api_config(opted | wrong, verified_hyperdrive_ids=(*bindings, "9" * 32))
        with self.assertRaises(ValueError):
            launch.api_config(opted | {"PRODUCTION_MB_PLACEMENT_HYPERDRIVE_ID": ""}, verified_hyperdrive_ids=bindings)
        # Fulfilment's own switch wins over the import settings, even malformed ones.
        off = launch.api_config(env | {"REQUEST_FULFILMENT_PRODUCTION_ENABLED": "false"}, verified_hyperdrive_ids=bindings[:-1])
        for settings in ({}, {start: "yes", rights: "yes"}, {rights: ""}):
            with self.subTest(off=settings):
                self.assertEqual(launch.api_config(opted | settings | {"REQUEST_FULFILMENT_PRODUCTION_ENABLED": "false"},
                                                   verified_hyperdrive_ids=bindings[:-1]), off)

    def test_request_fulfilment_policy_uses_private_catalogue_and_its_own_credential(self):
        env = PLAYBACK | {
            "PRODUCTION_REQUEST_FULFILMENT_INGEST_BEARER": "ntk_" + "Z" * 43,
            "PRODUCTION_REQUEST_FULFILMENT_CREDENTIAL_ID": "fulfilment_fixture",
        }
        secrets = {
            "NATIVE_REST_PEPPER_BASE64": PEPPER,
            "PROGRAMMATIC_INGEST_POLICY": POLICY,
            "PRIVATE_LISTENING_COHORT": json.dumps({"owner_user_id": "owner-1", "library_scope": {
                "environment_id": PLAYBACK["PRIVATE_PLAYBACK_PRODUCTION_ENVIRONMENT"],
                "library_id": "00000000-0000-4000-8000-000000000099",
            }}),
        }
        rendered = launch.fulfilment_writer_secrets(env, secrets)
        policy = json.loads(rendered["REQUEST_FULFILMENT_INGEST_POLICY"])
        self.assertEqual(rendered["REQUEST_FULFILMENT_OWNER_ID"], "owner-1")
        self.assertEqual(policy["library"], "00000000-0000-4000-8000-000000000099")
        with self.assertRaisesRegex(ValueError, "separate ingest credential"):
            launch.fulfilment_writer_secrets(env | {"PRODUCTION_REQUEST_FULFILMENT_CREDENTIAL_ID": "fixture_credential"}, secrets)
        with self.assertRaisesRegex(ValueError, "PRODUCTION_MUSIC_SOURCE_BASE_URL"):
            launch.music_source_secrets(env | {"PRODUCTION_MUSIC_SOURCE_BASE_URL": "https://source.example/path"})

    def test_seed_key_is_optional_and_must_be_long_url_safe_text(self):
        env = {"PRODUCTION_MUSIC_SOURCE_BASE_URL": "https://source.example", "PRODUCTION_MUSIC_SOURCE_API_KEY": "key"}
        self.assertNotIn("REQUEST_SEED_KEY", launch.music_source_secrets(env))
        self.assertEqual(launch.music_source_secrets(env | {"PRODUCTION_REQUEST_SEED_KEY": "k" * 43})["REQUEST_SEED_KEY"], "k" * 43)
        with self.assertRaisesRegex(ValueError, "PRODUCTION_REQUEST_SEED_KEY"):
            launch.music_source_secrets(env | {"PRODUCTION_REQUEST_SEED_KEY": "short"})

    def test_first_launch_api_secrets_preserve_legacy_key_bytes(self):
        session, vault = b"\xfb" * 32, b"\xff" * 32
        env = {"SESSION_SECRET_BASE64": _b64.b64encode(session).decode(),
               "VAULT_KEK_BASE64": _b64.b64encode(vault).decode(),
               "EMAIL_API_KEY": "synthetic-mail", "EMAIL_WEBHOOK_URL": "https://example.invalid/send"}
        rendered = launch.first_launch_api_secrets(env)
        self.assertEqual(rendered, env | {
            "SESSION_SECRET_BASE64": _b64.urlsafe_b64encode(session).decode().rstrip("="),
            "VAULT_KEK_BASE64": _b64.urlsafe_b64encode(vault).decode().rstrip("="),
        })
        self.assertEqual(launch.first_launch_api_secrets(rendered), rendered)
        armed = launch.first_launch_api_secrets(env | {
            "PRODUCTION_ACCESS_OWNER_EMAIL": " Owner@Example.Test ",
        })
        self.assertEqual(armed, rendered | {"OWNER_BOOTSTRAP_EMAIL": "owner@example.test"})
        with self.assertRaisesRegex(ValueError, "Production owner email is invalid"):
            launch.first_launch_api_secrets(env | {"PRODUCTION_ACCESS_OWNER_EMAIL": "bad"})

    def test_routed_api_keeps_the_owner_email_in_the_secret_bundle(self):
        with tempfile.TemporaryDirectory() as work:
            path = Path(work, "api-secrets.json")
            email = "owner@example.test"
            result = subprocess.run(
                [sys.executable, "-I", str(Path(launch.__file__)), "api",
                 "--verified-hyperdrive-id", APP_DB, "--owner-bootstrap-secrets-file", str(path)],
                env=BASE | {"PRODUCTION_ACCESS_OWNER_EMAIL": email},
                check=True, capture_output=True, text=True,
            )
            self.assertNotIn(email, result.stdout)
            self.assertEqual(json.loads(path.read_text()), {"OWNER_BOOTSTRAP_EMAIL": email})
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)

    def test_first_launch_api_secrets_refuse_invalid_key_material(self):
        valid = _b64.urlsafe_b64encode(bytes(32)).decode().rstrip("=")
        env = {"SESSION_SECRET_BASE64": valid, "VAULT_KEK_BASE64": valid,
               "EMAIL_API_KEY": "synthetic-mail", "EMAIL_WEBHOOK_URL": "https://example.invalid/send"}
        for name, bad in (("SESSION_SECRET_BASE64", ""),
                          ("SESSION_SECRET_BASE64", valid + "\n"),
                          ("SESSION_SECRET_BASE64", valid[:-1] + "B"),
                          ("SESSION_SECRET_BASE64", _b64.b64encode(bytes(31)).decode()),
                          ("VAULT_KEK_BASE64", _b64.b64encode(bytes(33)).decode())):
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, name):
                launch.first_launch_api_secrets(env | {name: bad})

    def test_api_starts_unrouted_and_disarmed(self):
        config = launch.api_config(BASE, verified_hyperdrive_ids=(APP_DB,))
        self.assertEqual(config["compatibility_flags"],
                         ["enable_request_signal", "fetch_redirect_error", "global_fetch_strictly_public"])
        self.assertEqual(config["name"], "nntune-api")
        self.assertFalse(config["workers_dev"])
        self.assertFalse(config["preview_urls"])
        self.assertEqual(config["placement"], {"region": "aws:us-east-1"}, "beside the PlanetScale origin")
        self.assertEqual(config["observability"], {
            "enabled": True,
            "head_sampling_rate": 1.0,
            "redact_query_string": True,
            "logs": {"enabled": True, "invocation_logs": True},
            "traces": {"enabled": True},
        })
        self.assertTrue({"build", "routes", "services", "r2_buckets"}.isdisjoint(config))
        self.assertEqual(config["vars"], {
            "RP_ID": "nntune.com",
            "RP_ORIGIN": "https://nntune.com",
            "BUILD_SHA": BASE["DEPLOY_SHA"], "RELEASE_SHA": BASE["DEPLOY_SHA"],
            "SESSION_TTL_SECS": "86400",
            "VAULT_KEK_VERSION": "1",
            "HYPERDRIVE_CACHING_DISABLED": "1",
            "INVITES_REQUIRED": "true",
            "PRIVATE_PLAYBACK_ENABLED": "false",
        })

    def test_ingest_custody_stays_out_of_the_disarmed_launch(self):
        baseline = launch.api_config(BASE, verified_hyperdrive_ids=(APP_DB,))
        env = BASE | KOFRA | INGEST
        config = launch.api_config(env, verified_hyperdrive_ids=(APP_DB,))
        self.assertEqual(config, baseline)
        with self.assertRaisesRegex(ValueError, "require an armed production Worker"):
            launch.kofra_secrets(env, "api", config)

    def test_headless_playback_needs_both_arms_and_names_the_production_stream(self):
        auth, writer = "d" * 32, "e" * 32
        armed = BASE | KOFRA | PLAYBACK | PLAYBACK_SECRETS | INGEST | {
            "PRIVATE_PLAYBACK_PRODUCTION_ENABLED": "true", "PROGRAMMATIC_INGEST_PRODUCTION_ENABLED": "true",
            "PRODUCTION_PROGRAMMATIC_INGEST_AUTH_DB_ID": auth, "PRODUCTION_PROGRAMMATIC_INGEST_WRITER_DB_ID": writer,
        }
        ids = (APP_DB, auth, writer)
        for value in ("", "false"):
            with self.subTest(value=value):
                variables = launch.api_config(armed | {"HEADLESS_PLAYBACK_PRODUCTION_ENABLED": value},
                                              verified_hyperdrive_ids=ids)["vars"]
                self.assertTrue({"HEADLESS_PLAYBACK", "STREAM_PUBLIC_ORIGIN"}.isdisjoint(variables))
        variables = launch.api_config(armed | {"HEADLESS_PLAYBACK_PRODUCTION_ENABLED": "true"},
                                      verified_hyperdrive_ids=ids)["vars"]
        self.assertEqual((variables["HEADLESS_PLAYBACK"], variables["STREAM_PUBLIC_ORIGIN"]),
                         ("1", "https://stream.nntune.com"))
        for missing, verified in (("PRIVATE_PLAYBACK_PRODUCTION_ENABLED", ids),
                                  ("PROGRAMMATIC_INGEST_PRODUCTION_ENABLED", (APP_DB,))):
            env = armed | {missing: "false", "HEADLESS_PLAYBACK_PRODUCTION_ENABLED": "true"}
            with self.subTest(missing=missing), self.assertRaisesRegex(ValueError, "ingest and playback arms"):
                launch.api_config(env, verified_hyperdrive_ids=verified)
        with self.assertRaisesRegex(ValueError, "HEADLESS_PLAYBACK_PRODUCTION_ENABLED"):
            launch.api_config(armed | {"HEADLESS_PLAYBACK_PRODUCTION_ENABLED": "1"}, verified_hyperdrive_ids=ids)

    def test_protected_player_is_off_unless_armed_and_needs_the_playback_arm(self):
        armed = BASE | KOFRA | PLAYBACK | PLAYBACK_SECRETS | {"PRIVATE_PLAYBACK_PRODUCTION_ENABLED": "true"}
        ids = (APP_DB,)
        gate = lambda env: launch.api_config(armed | env, verified_hyperdrive_ids=ids)["vars"]
        for value in ("", "false", "off"):
            with self.subTest(value=value):
                variables = gate({"PROTECTED_PLAYER_PRODUCTION": value,
                                  "PROTECTED_PLAYER_PRODUCTION_ALLOW": "member-1"})
                self.assertTrue({"PROTECTED_PLAYER", "PROTECTED_PLAYER_ALLOW"}.isdisjoint(variables))
        self.assertEqual(gate({"PROTECTED_PLAYER_PRODUCTION": "on", "PROTECTED_PLAYER_PRODUCTION_ALLOW": "member-1"})
                         ["PROTECTED_PLAYER"], "on")
        self.assertNotIn("PROTECTED_PLAYER_ALLOW", gate({"PROTECTED_PLAYER_PRODUCTION": "on",
                                                         "PROTECTED_PLAYER_PRODUCTION_ALLOW": "member-1"}))
        variables = gate({"PROTECTED_PLAYER_PRODUCTION": "admin", "PROTECTED_PLAYER_PRODUCTION_ALLOW": "member-1,u_2"})
        self.assertEqual((variables["PROTECTED_PLAYER"], variables["PROTECTED_PLAYER_ALLOW"]), ("admin", "member-1,u_2"))
        self.assertNotIn("PROTECTED_PLAYER_ALLOW", gate({"PROTECTED_PLAYER_PRODUCTION": "admin"}))
        twenty = ",".join(f"{i:02d}" + "x" * 62 for i in range(20))
        self.assertEqual(gate({"PROTECTED_PLAYER_PRODUCTION": "admin", "PROTECTED_PLAYER_PRODUCTION_ALLOW": twenty})
                         ["PROTECTED_PLAYER_ALLOW"], twenty)
        for invalid in ({"PROTECTED_PLAYER_PRODUCTION": "true"},
                        {"PROTECTED_PLAYER_PRODUCTION": "admin", "PROTECTED_PLAYER_PRODUCTION_ALLOW": "a b"},
                        {"PROTECTED_PLAYER_PRODUCTION": "admin", "PROTECTED_PLAYER_PRODUCTION_ALLOW": "a,,b"},
                        {"PROTECTED_PLAYER_PRODUCTION": "admin", "PROTECTED_PLAYER_PRODUCTION_ALLOW": twenty + ",21"},
                        {"PROTECTED_PLAYER_PRODUCTION": "on", "PRIVATE_PLAYBACK_PRODUCTION_ENABLED": "false"}):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                gate(invalid)

    def test_music_fixture_requires_protected_plan_and_disarms_for_headless(self):
        auth, writer, fulfilment = "d" * 32, "e" * 32, "f" * 32
        ids = (APP_DB, auth, writer)
        env = BASE | KOFRA | PLAYBACK | PLAYBACK_SECRETS | INGEST | {
            "PROGRAMMATIC_INGEST_PRODUCTION_ENABLED": "true",
            "PRIVATE_PLAYBACK_PRODUCTION_ENABLED": "true",
            "PRODUCTION_PROGRAMMATIC_INGEST_AUTH_DB_ID": auth,
            "PRODUCTION_PROGRAMMATIC_INGEST_WRITER_DB_ID": writer,
            "PRODUCTION_REQUEST_FULFILMENT_DB_ID": fulfilment,
            "PRODUCTION_REQUEST_FULFILMENT_INGEST_BEARER": "ntk_" + "Z" * 43,
            "PRODUCTION_REQUEST_FULFILMENT_CREDENTIAL_ID": "fulfilment_fixture",
            "PRODUCTION_PRIVATE_LISTENING_COHORT": json.dumps(json.loads(COHORT) | {"library_scope": {
                "environment_id": PLAYBACK["PRIVATE_PLAYBACK_PRODUCTION_ENVIRONMENT"],
                "library_id": PLAYBACK["PRIVATE_PLAYBACK_PRODUCTION_LIBRARY"],
            }}),
            "KOFRA_S3_RW_ACCESS_KEY_ID": "FIXTUREWRITE",
            "KOFRA_S3_RW_SECRET_ACCESS_KEY": "synthetic-writer",
        }
        flag = "MUSIC_P1_PRODUCTION_FIXTURE_ENABLED"
        plan = "PRODUCTION_MUSIC_P1_FIXTURE_PLAN"
        valid = launch.json.dumps({"owner": "owner-1", "expires_at": int(launch.time.time()) + 600,
                                   "tracks": [{}, {}]})
        off = launch.api_config(env | {plan: valid}, verified_hyperdrive_ids=ids)
        self.assertNotIn("MUSIC_P1_FIXTURE_ENABLED", off["vars"])
        self.assertNotIn("MUSIC_P1_FIXTURE_PLAN", launch.kofra_secrets(env | {plan: valid}, "api", off))
        armed = env | {flag: "true", plan: valid}
        api = launch.api_config(armed, verified_hyperdrive_ids=(*ids, fulfilment))
        self.assertEqual(api["vars"]["MUSIC_P1_FIXTURE_ENABLED"], "1")
        self.assertEqual(api["vars"]["REQUEST_FULFILMENT_SOURCE_AUDIO"], "1")
        self.assertNotIn("REQUEST_FULFILMENT_ENABLED", api["vars"])
        self.assertEqual(api["triggers"]["crons"], [])
        self.assertIn({"binding": "REQUEST_FULFILMENT_INGEST_DB", "id": fulfilment}, api["hyperdrive"])
        secrets = launch.kofra_secrets(armed, "api", api)
        self.assertEqual(secrets["MUSIC_P1_FIXTURE_PLAN"], valid)
        self.assertEqual(json.loads(secrets["REQUEST_FULFILMENT_INGEST_POLICY"])["library"],
                         PLAYBACK["PRIVATE_PLAYBACK_PRODUCTION_LIBRARY"])
        self.assertNotIn("MUSIC_SOURCE_API_KEY", secrets)
        for override in ({"HEADLESS_PLAYBACK_PRODUCTION_ENABLED": "true"},
                         {"PRIVATE_PLAYBACK_PRODUCTION_ENABLED": "false"}):
            with self.subTest(override=override), self.assertRaisesRegex(ValueError, "headless playback off|requires the production ingest and playback arms"):
                launch.api_config(armed | override, verified_hyperdrive_ids=(*ids, fulfilment))
        for invalid in ("", valid.replace("owner-1", "different-owner"),
                        valid.replace(str(launch.json.loads(valid)["expires_at"]), "1")):
            with self.subTest(plan=invalid), self.assertRaisesRegex(ValueError, "fixture plan"):
                launch.kofra_secrets(armed | {plan: invalid}, "api", api)

    def test_hyperdrive_requires_separate_verified_bindings(self):
        for requested, verified in ((MB_DB, (APP_DB,)), (APP_DB, (APP_DB,)), (MB_DB, (MB_DB,))):
            with self.subTest(requested=requested, verified=verified):
                env = BASE | {"PRODUCTION_MB_HYPERDRIVE_ID": requested}
                with self.assertRaisesRegex(ValueError, "verified target"):
                    launch.api_config(env, verified_hyperdrive_ids=verified)
        config = launch.api_config(
            BASE | {"PRODUCTION_MB_HYPERDRIVE_ID": MB_DB}, verified_hyperdrive_ids=(APP_DB, MB_DB),
        )
        self.assertEqual(config["hyperdrive"], [
            {"binding": "HYPERDRIVE", "id": APP_DB}, {"binding": "MB_DB", "id": MB_DB},
        ])
        self.assertFalse({"hyperdrive", "d1_databases"} & launch.stream_config(BASE).keys(),
                         "plan decisions stay at grant issuance in the api; stream gets no database")

    def test_mb_worker_uses_the_verified_production_mirror_and_private_cache(self):
        env = BASE | {"PRODUCTION_MB_HYPERDRIVE_ID": MB_DB}
        config = launch.mb_config(env, verified_hyperdrive_ids=[MB_DB])
        self.assertEqual(config["placement"], {"region": "aws:us-east-1"})
        self.assertEqual(config["name"], "nntune-mb-production")
        self.assertFalse(config["workers_dev"])
        self.assertFalse(config["preview_urls"])
        self.assertNotIn("routes", config)
        self.assertEqual(config["vars"], {"BUILD_SHA": BASE["DEPLOY_SHA"], "RELEASE_SHA": BASE["DEPLOY_SHA"], "ENVIRONMENT": "production",
                                          "ART_ENABLED": "1"})
        self.assertEqual(config["hyperdrive"], [{"binding": "MB_DB", "id": MB_DB}])
        self.assertEqual(config["r2_buckets"], [{"binding": "ART_CACHE", "bucket_name": "nntunev2-art-prod"}])
        for invalid in (APP_DB, "f446a99b2ae147549049d6d02298eb48", "1c6460d5112448888031973c87f671bc"):
            with self.subTest(invalid=invalid), self.assertRaisesRegex(ValueError, "distinct verified Hyperdrive"):
                launch.mb_config(env | {"PRODUCTION_MB_HYPERDRIVE_ID": invalid}, verified_hyperdrive_ids=[invalid])
        with self.assertRaisesRegex(ValueError, "distinct verified Hyperdrive"):
            launch.mb_config(env, verified_hyperdrive_ids=[])

    def test_api_artwork_is_independent_of_the_mirror_and_requires_a_verified_binding(self):
        art = BASE | {"ART_PRODUCTION_ENABLED": "true"}
        with self.assertRaisesRegex(ValueError, "verified MusicBrainz mirror"):
            launch.api_config(art, verified_hyperdrive_ids=(APP_DB,))
        env = art | {"PRODUCTION_MB_HYPERDRIVE_ID": MB_DB}
        config = launch.api_config(env, verified_hyperdrive_ids=(APP_DB, MB_DB))
        self.assertEqual(config["services"], [{"binding": "ART_MB", "service": "nntune-mb-production"}])
        self.assertEqual(config["vars"]["ART_PUBLIC_ORIGIN"], "https://art.nntune.com")
        self.assertNotIn("routes", config)
        fallback = launch.api_config(env | {"PRODUCTION_ART_PUBLIC_ORIGIN": "https://stream.nntune.com"},
                                    verified_hyperdrive_ids=(APP_DB, MB_DB))
        self.assertEqual(fallback["vars"]["ART_PUBLIC_ORIGIN"], "https://stream.nntune.com")
        with self.assertRaisesRegex(ValueError, "Invalid production artwork origin"):
            launch.api_config(env | {"PRODUCTION_ART_PUBLIC_ORIGIN": "https://nntune.com"},
                              verified_hyperdrive_ids=(APP_DB, MB_DB))
        dormant = launch.api_config(env | {"ART_PRODUCTION_ENABLED": "false"},
                                   verified_hyperdrive_ids=(APP_DB, MB_DB))
        self.assertEqual(dormant["hyperdrive"], config["hyperdrive"])
        self.assertNotIn("services", dormant)
        self.assertNotIn("ART_ENABLED", dormant["vars"])

    def test_first_byte_selector_renders_only_for_armed_stream(self):
        flag = "PRIVATE_PLAYBACK_PRODUCTION_PIPELINED_FIRST_BYTE"
        binding = "PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE"
        armed = BASE | KOFRA | PLAYBACK | PLAYBACK_SECRETS | {"PRIVATE_PLAYBACK_PRODUCTION_ENABLED": "true"}
        self.assertNotIn(binding, launch.stream_config(armed)["vars"])
        self.assertNotIn(binding, launch.stream_config(armed | {flag: "false"})["vars"])
        self.assertEqual(launch.stream_config(armed | {flag: "true"})["vars"][binding], "true")
        self.assertNotIn(binding, launch.stream_config(BASE | {flag: "true"})["vars"])
        self.assertNotIn(binding, launch.api_config(BASE | {flag: "true"}, verified_hyperdrive_ids=(APP_DB,))["vars"])
        with self.assertRaisesRegex(ValueError, flag):
            launch.stream_config(armed | {flag: "TRUE"})

    def test_armed_workers_pin_kofra_roles_and_omit_credentials_from_config(self):
        auth, writer = "d" * 32, "e" * 32
        env = BASE | KOFRA | PLAYBACK | PLAYBACK_SECRETS | INGEST | {
            "PRIVATE_PLAYBACK_PRODUCTION_ENABLED": "true", "PROGRAMMATIC_INGEST_PRODUCTION_ENABLED": "true",
            "PRODUCTION_PROGRAMMATIC_INGEST_AUTH_DB_ID": auth, "PRODUCTION_PROGRAMMATIC_INGEST_WRITER_DB_ID": writer,
            "KOFRA_S3_RW_ACCESS_KEY_ID": "FIXTUREWRITE", "KOFRA_S3_RW_SECRET_ACCESS_KEY": "synthetic-writer",
            "KOFRA_S3_RO_ACCESS_KEY_ID": "FIXTUREREAD",
        }
        with self.assertRaisesRegex(ValueError, "verified target"):
            launch.api_config(env, verified_hyperdrive_ids=(APP_DB, auth))
        api = launch.api_config(env, verified_hyperdrive_ids=(APP_DB, auth, writer))
        stream = launch.stream_config(env)
        self.assertEqual(api["services"], [{"binding": "STREAM", "service": "nntune-stream"}])
        self.assertEqual(stream["services"], [{"binding": "API", "service": "nntune-api"}])
        self.assertEqual(api["vars"]["PROGRAMMATIC_INGEST_S3_BUCKET"], "nntune-prod")
        self.assertEqual(stream["vars"]["PRIVATE_PLAYBACK_S3_BUCKET"], "nntune-prod")
        self.assertEqual(launch.kofra_secrets(env, "api", api), {
            "KOFRA_S3_RW_ACCESS_KEY_ID": "FIXTUREWRITE", "KOFRA_S3_RW_SECRET_ACCESS_KEY": "synthetic-writer",
            "PROGRAMMATIC_INGEST_POLICY": launch.json.dumps(launch.json.loads(POLICY), separators=(",", ":"),
                                                            sort_keys=True),
            "PROGRAMMATIC_INGEST_MEDIA_ROOT": "3b" * 32, "PROGRAMMATIC_INGEST_DATABASE_OID": "24680",
            "NATIVE_REST_PEPPER_BASE64": "W1tb" * 11, "NATIVE_REST_PEPPER_VERSION": "1", **CUSTODY,
            "PRIVATE_LISTENING_COHORT": COHORT,
        })
        self.assertNotIn("3b" * 32, repr(api))
        self.assertEqual(launch.kofra_secrets(env, "stream", stream), {
            "PRIVATE_PLAYBACK_S3_ENV_ACCESS_KEY_ID": "FIXTUREREAD",
            "PRIVATE_PLAYBACK_S3_ENV_SECRET_ACCESS_KEY": "synthetic-omitted-secret", **CUSTODY,
        })
        self.assertEqual(stream["vars"]["BUILD_SHA"], "c" * 40)
        self.assertNotIn("FIXTURE", repr((api, stream)))
        self.assertNotIn("synthetic-custody", repr((api, stream)))
        playback_only = env | {"PROGRAMMATIC_INGEST_PRODUCTION_ENABLED": "false"}
        self.assertEqual(launch.kofra_secrets(playback_only, "api",
                                              launch.api_config(playback_only, verified_hyperdrive_ids=(APP_DB,))),
                         CUSTODY | {"PRIVATE_LISTENING_COHORT": COHORT})
        fingerprint = api["vars"]["PRIVATE_PLAYBACK_CUSTODY_FINGERPRINT"]
        self.assertRegex(fingerprint, "^[0-9a-f]{64}$")
        self.assertEqual(stream["vars"]["PRIVATE_PLAYBACK_CUSTODY_FINGERPRINT"], fingerprint)
        rotated = launch.stream_config(env | {"PRODUCTION_PLAY_GRANT_SECRET": "synthetic-grant-" + "h" * 20})
        self.assertNotEqual(rotated["vars"]["PRIVATE_PLAYBACK_CUSTODY_FINGERPRINT"], fingerprint)
        for cohort in ("", "{}", '{"owner_user_id":"o","invite_ids":[0],"expires_at":4102444800}',
                       '{"owner_user_id":"o","invite_ids":[1],"expires_at":1}',
                       '{"owner_user_id":"o","invite_ids":[1],"expires_at":4102444800,"extra":1}'):
            with self.subTest(cohort=cohort), self.assertRaisesRegex(ValueError, "COHORT"):
                launch.kofra_secrets(env | {"PRODUCTION_PRIVATE_LISTENING_COHORT": cohort}, "api", api)
        self.assertNotIn("PRIVATE_LISTENING_COHORT", launch.kofra_secrets(env, "stream", stream))
        scope = '"library_scope":{"environment_id":"%s","library_id":"%s"}'
        good = ('{"owner_user_id":"o","invite_ids":[1],"expires_at":4102444800,' +
                scope % (PLAYBACK["PRIVATE_PLAYBACK_PRODUCTION_ENVIRONMENT"], PLAYBACK["PRIVATE_PLAYBACK_PRODUCTION_LIBRARY"]) + "}")
        launch.kofra_secrets(env | {"PRODUCTION_PRIVATE_LISTENING_COHORT": good}, "api", api)
        for cohort in ('{"owner_user_id":"o.wner","invite_ids":[1],"expires_at":4102444800}',
                       '{"owner_user_id":"o","invite_ids":[1],"expires_at":9223372036854775808}',
                       '{"owner_user_id":"o","invite_ids":[9223372036854775808],"expires_at":4102444800}',
                       '{"owner_user_id":"o","invite_ids":[true],"expires_at":4102444800}',
                       '{"owner_user_id":"o","invite_ids":[1],"expires_at":4102444800,"library_scope":{}}',
                       good.replace(PLAYBACK["PRIVATE_PLAYBACK_PRODUCTION_LIBRARY"], "00000000-0000-4000-8000-000000000009")):
            with self.subTest(cohort=cohort), self.assertRaisesRegex(ValueError, "COHORT"):
                launch.kofra_secrets(env | {"PRODUCTION_PRIVATE_LISTENING_COHORT": cohort}, "api", api)
        same_library = env | {"PRIVATE_PLAYBACK_PRODUCTION_LIBRARY": launch.json.loads(POLICY)["library"]}
        with self.assertRaisesRegex(ValueError, "distinct libraries"):
            launch.kofra_secrets(same_library, "api", launch.api_config(
                same_library, verified_hyperdrive_ids=(APP_DB, auth, writer)))
        for change in ({"PRODUCTION_PRIVATE_PLAYBACK_ROOT_KEY": "5d" * 32},
                       {"PRIVATE_PLAYBACK_PRODUCTION_ENVIRONMENT": "00000000-0000-4000-8000-000000000009"},
                       {"PRIVATE_PLAYBACK_PRODUCTION_S3_CONFIGURATION": "00000000-0000-4000-8000-000000000009"},
                       {"PRIVATE_PLAYBACK_PRODUCTION_ROOT_VERSION": "00000000-0000-4000-8000-000000000009"}):
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, "share environment"):
                launch.kofra_secrets(env | change, "api", launch.api_config(
                    env | change, verified_hyperdrive_ids=(APP_DB, auth, writer)))
        for name in ("PRODUCTION_PRIVATE_PLAYBACK_ROOT_KEY", "PRODUCTION_PLAY_GRANT_SECRET", "PRODUCTION_METER_SINK_SECRET"):
            with self.subTest(missing=name), self.assertRaisesRegex(ValueError, name):
                launch.kofra_secrets(env | {name: "short"}, "stream", stream)
        with self.assertRaisesRegex(ValueError, "distinct"):
            launch.kofra_secrets(env | {"PRODUCTION_PLAY_GRANT_SECRET": CUSTODY["PRIVATE_PLAYBACK_CUSTODY_SECRET"]},
                                 "stream", stream)
        with self.assertRaisesRegex(ValueError, "armed production Worker"):
            launch.kofra_secrets(env, "api", launch.api_config(BASE, verified_hyperdrive_ids=(APP_DB,)))
        with self.assertRaisesRegex(ValueError, "KOFRA_S3_BUCKET"):
            launch.stream_config(env | {"KOFRA_S3_BUCKET": "nntune-staging"})

    def test_ingest_secrets_refuse_malformed_policy_and_root(self):
        launch.ingest_secrets(INGEST)
        loads = launch.json.loads
        bad_policies = [
            "", "[]", "{}", POLICY.replace("4000", "1000", 1),
            launch.json.dumps({**loads(POLICY), "extra": 1}),
            launch.json.dumps({**loads(POLICY), "credentials": []}),
            launch.json.dumps({**loads(POLICY), "credentials": loads(POLICY)["credentials"] * 2}),
            POLICY.replace(HMAC, HMAC.upper()),
        ]
        for policy in bad_policies:
            with self.subTest(policy=policy), self.assertRaisesRegex(ValueError, "POLICY"):
                launch.ingest_secrets(INGEST | {"PRODUCTION_PROGRAMMATIC_INGEST_POLICY": policy})
        seed = loads(INGEST["PRODUCTION_PROGRAMMATIC_INGEST_SEED"])
        for change in ({"credential_id": "other"}, {"key_hmac": "e" * 64}, {"library": seed["environment"]},
                       {"pepper_version": "2"}):
            with self.subTest(seed=change), self.assertRaisesRegex(ValueError, "SEED"):
                launch.ingest_secrets(INGEST | {"PRODUCTION_PROGRAMMATIC_INGEST_SEED": launch.json.dumps(seed | change)})
        for pepper in ("W1tb" * 10 + "W1s=", "+" * 43, "W1tb" * 10 + "W1", "W1tb" * 10 + "W1t"):
            with self.subTest(pepper=pepper), self.assertRaisesRegex(ValueError, "PEPPER_BASE64"):
                launch.ingest_secrets(INGEST | {"PRODUCTION_NATIVE_REST_PEPPER_BASE64": pepper})
        for bearer in ("", "ntk_" + "K" * 42 + "-", "ntk_" + "L" * 43):
            with self.subTest(bearer=bearer), self.assertRaisesRegex(ValueError, "SMOKE_BEARER"):
                launch.ingest_secrets(INGEST | {"PRODUCTION_PROGRAMMATIC_INGEST_SMOKE_BEARER": bearer})
        for size in (32, 256):
            pepper = _b64.urlsafe_b64encode(bytes(range(size % 256)) if size < 256 else bytes(range(256))).rstrip(b"=")
            pepper = pepper.decode()
            digest = _hmac.new(_b64.urlsafe_b64decode(pepper + "=" * (-len(pepper) % 4)), BEARER.encode(),
                               _hashlib.sha256).hexdigest()
            env = INGEST | {"PRODUCTION_NATIVE_REST_PEPPER_BASE64": pepper,
                            "PRODUCTION_PROGRAMMATIC_INGEST_POLICY": POLICY.replace(HMAC, digest),
                            "PRODUCTION_PROGRAMMATIC_INGEST_SEED":
                                INGEST["PRODUCTION_PROGRAMMATIC_INGEST_SEED"].replace(HMAC, digest)}
            with self.subTest(size=size):
                self.assertEqual(launch.ingest_secrets(env)["NATIVE_REST_PEPPER_BASE64"], pepper)
        for key, bad in (("PRODUCTION_PROGRAMMATIC_INGEST_MEDIA_ROOT", "3B" * 32),
                         ("PRODUCTION_DATABASE_OID", "0"), ("PRODUCTION_NATIVE_REST_PEPPER_VERSION", "")):
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, key):
                launch.ingest_secrets(INGEST | {key: bad})

    def test_storage_refuses_other_origins_and_buckets(self):
        for key, bad in (
            ("KOFRA_S3_ENDPOINT", ""),
            ("KOFRA_S3_ENDPOINT", "https://s3.kofra.app/path"),
            ("KOFRA_S3_ENDPOINT", "https://s3.kofra.app.example.test"),
            ("KOFRA_S3_BUCKET", "nntune-staging"),
            ("KOFRA_S3_REGION", "us-west-1"),
        ):
            with self.subTest(key=key):
                with self.assertRaisesRegex(ValueError, key):
                    launch.kofra_storage(KOFRA | {key: bad})

    def test_a_setting_nobody_set_is_refused_or_means_off(self):
        # Without this, the deploy succeeds and the Worker runs on its own default (#2949).
        meant = {"PROTECTED_PLAYER_PRODUCTION_ALLOW"}  # an empty list lets nobody in
        workflow = (Path(__file__).parents[1] / ".github/workflows/deploy-production.yml").read_text()
        deploy = workflow.split("\n  deploy:\n")[1]
        passed = re.findall(r"^ +(\w+): \$\{\{ vars\.\w+( \|\| .*)? \}\}$", deploy, re.M)
        ids = {name: f"{index:032x}" for index, name in enumerate(
            (name for name, _ in passed if re.fullmatch(r"PRODUCTION_\w+_(HYPERDRIVE|DB)_ID", name)), 1)}
        # Every switch on, so the settings behind it are read. The fixture and fulfilment exclude each other.
        switches = {name: "true" for name, _ in passed if name.endswith("_ENABLED")}
        env = BASE | KOFRA | PLAYBACK | ids | switches | {
            "MUSIC_P1_PRODUCTION_FIXTURE_ENABLED": "false", "ART_PRODUCTION_ENABLED": "true",
            "PROGRAMMATIC_INGEST_PRODUCTION_ENABLED": "true", "PROTECTED_PLAYER_PRODUCTION": "admin",
            "PRIVATE_PLAYBACK_PRODUCTION_CUSTODY_FINGERPRINT": "ab" * 32}
        read = set()

        class Settings(dict):
            def get(self, name, default=None):
                read.add(name)
                return super().get(name, default)

        def configs(**changed):
            given = Settings(env | changed)
            try:
                return (launch.api_config(given, verified_hyperdrive_ids=[given[name] for name in ids]),
                        launch.stream_config(given),
                        launch.mb_config(given, verified_hyperdrive_ids=[given["PRODUCTION_MB_HYPERDRIVE_ID"]]))
            except ValueError:
                return None

        def never_passed(job):
            return sorted(name for name in read if not re.search(rf"^ +{name}: |\b{name}=", job, re.M))

        self.assertIsNotNone(configs(), "Give the new setting a valid value in `env` above")
        self.assertEqual(never_passed(deploy), [],
                         "production-launch-config.py reads these, but deploy-production.yml never passes them")
        # A command that reads the setting does not pass it.
        dropped = re.sub(r"^ +PROTECTED_PLAYER_PRODUCTION: .*\n", "", deploy, flags=re.M)
        self.assertIn("$PROTECTED_PLAYER_PRODUCTION", dropped.replace("{", ""))
        self.assertEqual(never_passed(dropped), ["PROTECTED_PLAYER_PRODUCTION"])
        silent = [name for name, fallback in passed if name in read and not fallback
                  and configs(**{name: ""}) not in (None, configs(**{name: "false"}))]
        self.assertEqual(
            sorted(set(silent) - meant), [],
            "When one of these repository variables is not set, the deploy succeeds and the Worker uses its own default. "
            "Write the value into deploy-production.yml, as `${{ vars.NAME || '-1' }}`, or `|| ''` when the Worker's "
            "default is what you want. Or read it with checked(), which refuses an empty one.")

    def test_first_release_switches_are_explicit(self):
        env = {key: value for key, value in BASE.items() if key != "PRODUCTION_INVITES_REQUIRED"}
        with self.assertRaisesRegex(ValueError, "PRODUCTION_INVITES_REQUIRED"):
            launch.api_config(env, verified_hyperdrive_ids=(APP_DB,))

    def test_edge_plan_routes_the_api_paths(self):
        plan = launch.edge_plan(BASE)
        self.assertEqual(plan["access"], {"owner": {"domain": "nntune.com", "decision": "allow"}})
        self.assertEqual(plan["dns"], {
            "name": "nntune.com", "type": "AAAA", "content": "100::", "ttl": 1, "proxied": True,
        })
        self.assertEqual({route["pattern"]: route["script"] for route in plan["routes"]}, {
            "nntune.com/*": "nntune-web",
            "nntune.com/v1/*": "nntune-api",
            "nntune.com/healthz": "nntune-api",
            "nntune.com/api/library": "nntune-api",
        })


if __name__ == "__main__":
    unittest.main()
