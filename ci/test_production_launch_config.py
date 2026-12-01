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
    "PRIVATE_PLAYBACK_PRODUCTION_ENABLED": "false",
}
MEDIA = {
    "PRIVATE_PLAYBACK_PRODUCTION_ENABLED": "true",
    "PRIVATE_PLAYBACK_PRODUCTION_ENVIRONMENT": "00000000-0000-4000-8000-000000000001",
    "PRIVATE_PLAYBACK_PRODUCTION_LIBRARY": "00000000-0000-4000-8000-000000000002",
    "PRIVATE_PLAYBACK_PRODUCTION_S3_CONFIGURATION": "00000000-0000-4000-8000-000000000003",
    "PRIVATE_PLAYBACK_PRODUCTION_ROOT_VERSION": "00000000-0000-4000-8000-000000000004",
    "PRIVATE_PLAYBACK_PRODUCTION_S3_BUCKET": "library-production",
    "PRIVATE_PLAYBACK_PRODUCTION_S3_ENDPOINT": "https://objects.example.test",
    "PRIVATE_PLAYBACK_PRODUCTION_S3_REGION": "us-east-1",
}


class ProductionLaunchConfig(unittest.TestCase):
    def test_api_starts_unrouted_and_disarmed(self):
        config = launch.api_config(BASE, verified_hyperdrive_ids=(APP_DB,))
        self.assertEqual(config["name"], "nntune-api")
        self.assertFalse(config["workers_dev"])
        self.assertFalse(config["preview_urls"])
        self.assertTrue(config["observability"]["redact_query_string"])
        self.assertTrue({"build", "routes", "services", "r2_buckets"}.isdisjoint(config))
        self.assertEqual(config["vars"], {
            "RP_ID": "nntune.com",
            "RP_ORIGIN": "https://nntune.com",
            "BUILD_SHA": BASE["DEPLOY_SHA"],
            "SESSION_TTL_SECS": "86400",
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

    def test_armed_api_and_stream_share_storage_scope(self):
        env = BASE | MEDIA | {"PRIVATE_PLAYBACK_S3_SECRET_ACCESS_KEY": "synthetic-omitted-secret"}
        api = launch.api_config(env, verified_hyperdrive_ids=(APP_DB,))
        stream = launch.playback(env, launch.S3_SETTINGS)
        self.assertEqual(api["services"], [{"binding": "STREAM", "service": "nntune-stream"}])
        for key in ("ENABLED", "S3_CONFIGURATION", "S3_BUCKET", "ROOT_VERSION"):
            binding = f"PRIVATE_PLAYBACK_{key}"
            self.assertEqual(api["vars"][binding], stream[binding])
        self.assertEqual(stream["PRIVATE_PLAYBACK_S3_ENDPOINT"], MEDIA["PRIVATE_PLAYBACK_PRODUCTION_S3_ENDPOINT"])
        for variables in (api["vars"], stream):
            self.assertNotIn("PRIVATE_PLAYBACK_S3_SECRET_ACCESS_KEY", variables)

    def test_arming_refuses_missing_or_unsafe_storage_settings(self):
        for key, bad in (
            ("S3_ENDPOINT", ""),
            ("S3_ENDPOINT", "https://objects.example.test/path"),
            ("S3_ENDPOINT", "https://user:password@objects.example.test"),
            ("S3_BUCKET", "nntunev2-private-fixtures-staging"),
        ):
            with self.subTest(key=key):
                env = BASE | MEDIA | {f"PRIVATE_PLAYBACK_PRODUCTION_{key}": bad}
                with self.assertRaises(ValueError):
                    launch.api_config(env, verified_hyperdrive_ids=(APP_DB,))
        for missing in ("PRODUCTION_INVITES_REQUIRED", "PRIVATE_PLAYBACK_PRODUCTION_ENABLED"):
            with self.subTest(missing=missing):
                env = {key: value for key, value in BASE.items() if key != missing}
                with self.assertRaisesRegex(ValueError, missing):
                    launch.api_config(env, verified_hyperdrive_ids=(APP_DB,))

    def test_edge_match_is_scoped_to_native_subsonic(self):
        plan = launch.edge_plan()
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
