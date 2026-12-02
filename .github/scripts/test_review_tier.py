from pathlib import Path
import unittest

import yaml

from review_tier import classify

POLICY = yaml.safe_load((Path(__file__).resolve().parents[1] / "review-tiers.yml").read_text())


class ReviewTierTest(unittest.TestCase):
    def test_path_floors(self):
        cases = {
            "T0": (
                "apps/web/src/routes/login/+page.svelte", "apps/web/src/lib/cookies.ts",
                "apps/web/src/lib/StripeCheckout.ts", "workers/api/src/handlers.rs",
                "workers/ingest/src/lib.rs", "workers/mb/src/snapshot.rs",
                "workers/ingest/src/newznab.rs", "workers/ingest/src/indexer_fetch.rs",
                "workers/ingest/src/nzb_fetch.rs", "workers/ingest/src/multipart/s3_completion.rs",
                "workers/ingest/src/multipart/s3_fixture_preflight.rs",
                "workers/ingest/src/multipart/s3_fixture_retirement.rs",
                "apps/web/pnpm-workspace.yaml", "apps/web/package.json", "Cargo.lock",
                "migrations/0064_mb_cc0_refresh_state.sql", "crates/nntune-logging/src/lib.rs",
                ".github/workflows/ci.yml", ".github/rulesets/main.json", ".github/review-tiers.yml",
                ".github/scripts/database_bootstrap_role.py", ".github/scripts/staging_trial_cleanup.cjs",
                "e2e/tests/catalogue.spec.ts", "containers/mb-import/pg-env.sh",
                "crates/nntune-subsonic/src/app.rs", "crates/nntune-subsonic/src/routes.rs",
                "scripts/account_export.py", "workers/api/src/account_deletion.rs",
                "crates/nntune-subsonic/src/endpoints.rs", "apps/web/src/lib/userDelete.ts",
                "docs/production-database-bootstrap.md", "docs/first-private-music-launch.md",
                "workers/stream/src/enrolled_playback.rs", "workers/api/wrangler.toml.example",
                "scripts/private_trial_publication_locks.sql", "workers/new-worker/src/unclear.rs",
            ),
            "T1": (
                "README.md", "docs/artwork.md", "apps/web/src/routes/search/+page.svelte",
                "apps/web/src/lib/design/tokens.css", "workers/api/src/playlist_import_preview.rs",
                "workers/stream/src/range.rs", "workers/ingest/src/multipart/s3_xml.rs",
                "crates/nntune-core/tests/nzb_parse.rs", "scripts/genre_root_coverage.py", "docs/authors.md",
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
