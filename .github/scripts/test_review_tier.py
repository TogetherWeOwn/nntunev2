from pathlib import Path
import unittest

import yaml

from review_tier import classify

POLICY = yaml.safe_load((Path(__file__).resolve().parents[1] / "review-tiers.yml").read_text())


class ReviewTierTest(unittest.TestCase):
    def test_path_floors(self):
        cases = {
            "T0": (
                ".github/workflows/ci.yml", ".github/rulesets/main.json", ".github/review-tiers.yml",
                ".github/scripts/database_bootstrap_role.py", ".github/scripts/staging_trial_cleanup.cjs",
                "migrations/0064_mb_cc0_refresh_state.sql", "workers/ingest/src/library_shared_upsert.sql",
                "workers/ingest/src/dispatch.rs", "workers/ingest/src/pool_body.rs",
                "workers/ingest/src/multipart/s3_completion.rs", "workers/ingest/tests/multipart_readback_inventory.rs",
                "crates/nntune-core/src/digest_enrollment.rs", "fixtures/cc0/fetch_fixture.py",
                "apps/web/src/lib/db/catalogue.ts", "apps/web/src/lib/sql/queries.ts",
                "apps/web/src/build.rs", "apps/web/src/.cargo/config.toml", "apps/web/src/uv.lock",
                "apps/web/src/prepare.sh", "apps/web/src/Makefile", "apps/web/src/Containerfile",
                "apps/web/src/pyproject.toml", "apps/web/src/rust-toolchain.toml", "apps/web/pnpm-workspace.yaml",
                "apps/web/src/lib/OAuth2Client.ts", "apps/web/src/lib/sessionstore.ts", "apps/web/src/lib/StripeCheckout.ts",
                "apps/web/src/routes/api/ready/+server.ts", "apps/web/src/routes/home/+page.server.ts",
                "apps/web/src/lib/server/catalogue.ts", "apps/web/src/hooks.client.ts", "apps/web/src/env.ts",
                "apps/web/src/service-worker.ts", "apps/web/vite.config.ts", "apps/web/src/lib/userDelete.ts",
                "apps/web/static/_headers", "apps/web/static/appearance-init.js",
                "apps/web/static/placeholder-artwork.svg", "apps/web/static/nested/example.html",
                "apps/web/tests/account-action-abandonment.spec.ts", "e2e/tests/catalogue.spec.ts",
                "docs/adr/0015-standard-s3-storage-boundary.md", "docs/production-database-bootstrap.md",
                "scripts/account_export.py", "workers/api/src/account_deletion.rs",
                "workers/api/tests/support/disposable_accounts.rs", "workers/new-worker/src/unclear.rs",
            ),
            "T1": (
                "README.md", "docs/authors.md", "docs/artwork.md", "apps/web/src/routes/search/+page.svelte",
                "apps/web/src/lib/format.ts", "apps/web/static/icons/icon-192.png",
                "workers/api/src/playlist_import_preview.rs", "workers/stream/src/range.rs",
                "crates/nntune-core/tests/flac_boundaries.rs", "containers/genre-extract/extract.py",
                "fixtures/subsonic/getAlbum.json", "scripts/genre_root_coverage.py",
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
