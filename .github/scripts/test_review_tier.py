from pathlib import Path
import unittest

import yaml

from review_tier import classify

POLICY = yaml.safe_load((Path(__file__).resolve().parents[1] / "review-tiers.yml").read_text())


class ReviewTierTest(unittest.TestCase):
    def test_path_floors(self):
        cases = {
            "T0": (
                "apps/web/src/routes/login/+page.svelte", "workers/api/src/session.rs",
                "apps/web/src/lib/StripeCheckout.ts", "workers/api/src/handlers.rs",
                "workers/api/src/history_key.rs", "workers/stream/src/cold/secrets/reader.rs",
                "migrations/0064_mb_cc0_refresh_state.sql", "workers/api/src/private_library_schema.sql",
                ".github/workflows/ci.yml", ".github/rulesets/main.json", ".github/review-tiers.yml",
                ".github/scripts/database_bootstrap_role.py", ".github/scripts/binding_manifest.toml",
                ".github/scripts/staging_trial_cleanup.cjs", "containers/mb-import/pg-env.sh",
                "workers/api/src/private_listening_access.sql", "workers/api/src/plan_limits.rs",
                "workers/api/src/storage_digest_read/custody.rs", "workers/api/src/browser_playback_relay.rs",
                "ops/staging-s3-boundary/README.md", "workers/api/wrangler.toml.example",
                "scripts/account_export.py", "workers/api/src/account_deletion.rs",
                "workers/api/src/listen_history_controls.rs", "unclassified/new_module.rs",
                "workers/stream/src/enrolled_playback.rs", "workers/api/src/unclear.rs",
                "apps/web/src/routes/checkout/+page.server.ts", "apps/web/src/lib/cookies.ts",
                "apps/web/src/lib/userDelete.ts", "scripts/private_trial_publication_locks.sql",
                "docs/../unclassified", "workers/new-worker/src/lib.rs",
            ),
            "T1": (
                "README.md", "docs/artwork.md", "apps/web/src/routes/search/+page.svelte",
                "apps/web/src/lib/design/tokens.css", "workers/api/src/playlist_import_preview.rs",
                "workers/stream/src/range.rs", "workers/ingest/src/multipart/s3_xml.rs",
                "crates/nntune-core/tests/nzb_parse.rs", "scripts/genre_root_coverage.py",
                "docs/authors.md", "Cargo.lock",
            ),
        }
        for tier, paths in cases.items():
            for path in paths:
                with self.subTest(path=path):
                    self.assertEqual(classify([path], POLICY), tier)

    def test_highest_floor_applies_across_paths(self):
        paths = ["workers/api/src/session.rs", "README.md"]
        self.assertEqual(classify(paths, POLICY), "T0")
        self.assertEqual(classify(paths[::-1], POLICY), "T0")
        self.assertEqual(classify([], POLICY), "T0")
