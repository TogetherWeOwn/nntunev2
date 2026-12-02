import importlib.util
from pathlib import Path
import unittest


spec = importlib.util.spec_from_file_location(
    "production_launch_config", Path(__file__).with_name("production-launch-config.py")
)
launch = importlib.util.module_from_spec(spec)
spec.loader.exec_module(launch)

APP_DB = "a" * 32
MB_DB = "b" * 32
BASE = {
    "DEPLOY_SHA": "c" * 40,
    "PRODUCTION_API_HYPERDRIVE_ID": APP_DB,
    "PRODUCTION_INVITES_REQUIRED": "true",
    "PRODUCTION_SUBSONIC_ENABLED": "false",
}
KOFRA = {
    "KOFRA_S3_ENDPOINT": "https://s3.kofra.app",
    "KOFRA_S3_REGION": "auto",
    "KOFRA_S3_BUCKET": "nntune-prod",
    "KOFRA_S3_RO_SECRET_ACCESS_KEY": "synthetic-omitted-secret",
}
PLAYBACK = {f"PRIVATE_PLAYBACK_PRODUCTION_{name}": f"00000000-0000-4000-8000-00000000000{index}"
            for index, name in enumerate(("ENVIRONMENT", "LIBRARY", "S3_CONFIGURATION", "ROOT_VERSION"), 1)}


class ProductionLaunchConfig(unittest.TestCase):
    def test_api_starts_unrouted_and_disarmed(self):
        config = launch.api_config(BASE, verified_hyperdrive_ids=(APP_DB,))
        self.assertEqual(config["name"], "nntune-api")
        self.assertFalse(config["workers_dev"])
        self.assertFalse(config["preview_urls"])
        self.assertEqual(config["observability"], {
            "enabled": True,
            "head_sampling_rate": 1.0,
            "redact_query_string": True,
            "logs": {"enabled": True, "invocation_logs": True},
            "traces": {"enabled": False},
        })
        self.assertTrue({"build", "routes", "services", "r2_buckets"}.isdisjoint(config))
        self.assertEqual(config["vars"], {
            "RP_ID": "nntune.com",
            "RP_ORIGIN": "https://nntune.com",
            "BUILD_SHA": BASE["DEPLOY_SHA"],
            "SESSION_TTL_SECS": "86400",
            "VAULT_KEK_VERSION": "1",
            "HYPERDRIVE_CACHING_DISABLED": "1",
            "INVITES_REQUIRED": "true",
            "PRIVATE_PLAYBACK_ENABLED": "false",
        })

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

    def test_kofra_connection_is_path_style_and_independent_of_playback(self):
        for region in ("auto", "us-east-1"):
            env = KOFRA | {"KOFRA_S3_REGION": region}
            with self.subTest(region=region):
                self.assertEqual(launch.kofra_storage(env), {
                    "endpoint": "https://s3.kofra.app", "region": region,
                    "bucket": "nntune-prod", "force_path_style": True,
                })
        env = BASE | KOFRA
        api = launch.api_config(env, verified_hyperdrive_ids=(APP_DB,))
        self.assertNotIn("services", api)
        self.assertEqual(api["vars"]["PRIVATE_PLAYBACK_ENABLED"], "false")
        self.assertEqual(launch.stream_config(env)["vars"],
                         {"ENVIRONMENT": "production", "PRIVATE_PLAYBACK_ENABLED": "false"})

    def test_armed_workers_pin_kofra_roles_and_omit_credentials_from_config(self):
        auth, writer = "d" * 32, "e" * 32
        env = BASE | KOFRA | PLAYBACK | {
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
        })
        self.assertEqual(launch.kofra_secrets(env, "stream", stream), {
            "PRIVATE_PLAYBACK_S3_ENV_ACCESS_KEY_ID": "FIXTUREREAD",
            "PRIVATE_PLAYBACK_S3_ENV_SECRET_ACCESS_KEY": "synthetic-omitted-secret",
        })
        self.assertNotIn("FIXTURE", repr((api, stream)))
        with self.assertRaisesRegex(ValueError, "armed production Worker"):
            launch.kofra_secrets(env, "api", launch.api_config(BASE, verified_hyperdrive_ids=(APP_DB,)))
        with self.assertRaisesRegex(ValueError, "KOFRA_S3_BUCKET"):
            launch.stream_config(env | {"KOFRA_S3_BUCKET": "nntune-staging"})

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

    def test_first_release_switches_are_explicit(self):
        for missing in ("PRODUCTION_INVITES_REQUIRED", "PRODUCTION_SUBSONIC_ENABLED"):
            with self.subTest(missing=missing):
                env = {key: value for key, value in BASE.items() if key != missing}
                with self.assertRaisesRegex(ValueError, missing):
                    launch.api_config(env, verified_hyperdrive_ids=(APP_DB,))
        with self.assertRaisesRegex(ValueError, "PRODUCTION_SUBSONIC_ENABLED"):
            launch.edge_plan({"PRODUCTION_SUBSONIC_ENABLED": "1"})

    def test_edge_bypass_matches_api_subsonic_mount(self):
        disarmed = launch.edge_plan(BASE)
        self.assertEqual(disarmed["access"], {"owner": {"domain": "nntune.com", "decision": "allow"}})
        self.assertNotIn("nntune.com/rest/*", {route["pattern"] for route in disarmed["routes"]})
        env = BASE | {"PRODUCTION_SUBSONIC_ENABLED": "true"}
        plan = launch.edge_plan(env)
        self.assertEqual(
            launch.api_config(env, verified_hyperdrive_ids=(APP_DB,))["vars"]["SUBSONIC_REST_ENABLED"], "1",
        )
        self.assertEqual(plan["access"], {
            "owner": {"domain": "nntune.com", "decision": "allow"},
            "subsonic": {"domain": "nntune.com/rest/*", "decision": "bypass"},
        })
        self.assertEqual(plan["dns"], {
            "name": "nntune.com", "type": "AAAA", "content": "100::", "ttl": 1, "proxied": True,
        })
        self.assertEqual({route["pattern"]: route["script"] for route in plan["routes"]}, {
            "nntune.com/*": "nntune-web",
            "nntune.com/v1/*": "nntune-api",
            "nntune.com/healthz": "nntune-api",
            "nntune.com/api/library": "nntune-api",
            "nntune.com/rest/*": "nntune-api",
        })


if __name__ == "__main__":
    unittest.main()
