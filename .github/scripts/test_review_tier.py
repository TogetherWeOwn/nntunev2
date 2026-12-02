import unittest

import yaml

from review_tier import ROOT, classify


class ReviewTierTest(unittest.TestCase):
    def test_path_floors(self):
        policy = yaml.safe_load((ROOT / ".github/review-tiers.yml").read_text())
        cases = {
            "T0": (
                "apps/web/src/routes/login/+page.svelte", "workers/api/src/session.rs",
                "apps/web/src/lib/StripeCheckout.ts", "workers/api/src/handlers.rs",
                "workers/api/src/history_key.rs", "workers/stream/src/cold/secrets/reader.rs",
                "migrations/0064_mb_cc0_refresh_state.sql", "workers/api/src/private_library_schema.sql",
                ".github/workflows/ci.yml", ".github/rulesets/main.json", ".github/review-tiers.yml",
                ".github/scripts/test_review_tier.py", "ci/production_smoke_config.py",
                "ops/staging-s3-boundary/README.md", "workers/api/wrangler.toml.example",
                "scripts/account_export.py", "workers/api/src/account_deletion.rs",
                "workers/api/src/listen_history_controls.rs", "unclassified/new_module.rs",
                "docs/../unclassified", "workers/new-worker/src/lib.rs",
            ),
            "T1": (
                "README.md", "docs/artwork.md", "apps/web/src/routes/search/+page.svelte",
                "apps/web/src/lib/design/tokens.css", "workers/api/src/catalogue_art.rs",
                "workers/api/src/library_page.sql", "workers/ingest/src/multipart/s3_xml.rs",
                "crates/nntune-core/tests/nzb_parse.rs", "scripts/genre_root_coverage.py",
                ".github/scripts/check_fixture_licences.py", "docs/authors.md",
            ),
        }
        for tier, paths in cases.items():
            for path in paths:
                with self.subTest(path=path):
                    self.assertEqual(classify([path], policy), tier)

    def test_highest_floor_applies_across_paths(self):
        policy = yaml.safe_load((ROOT / ".github/review-tiers.yml").read_text())
        paths = ["workers/api/src/session.rs", "README.md"]
        self.assertEqual(classify(paths, policy), "T0")
        self.assertEqual(classify(paths[::-1], policy), "T0")
        self.assertEqual(classify([], policy), "T0")
