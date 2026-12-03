from pathlib import Path
import subprocess
import unittest

import yaml

from review_tier import classify, matches

ROOT = Path(__file__).resolve().parents[2]
POLICY = yaml.safe_load((ROOT / ".github/review-tiers.yml").read_text())


class ReviewTierTest(unittest.TestCase):
    def test_path_floors(self):
        cases = {
            "T0": (
                ".github/workflows/ci.yml", ".github/rulesets/main.json", ".github/review-tiers.yml",
                "migrations/0064_mb_cc0_refresh_state.sql", "crates/nntune-core/src/digest_enrollment.rs",
                "workers/api/tests/db/catalogue.rs", "workers/api/tests/sql/query.rs",
                "workers/api/tests/build.rs", "workers/api/tests/.cargo/config.toml",
                "workers/api/tests/uv.lock", "workers/api/tests/setup.sh", "workers/api/tests/Makefile",
                "workers/api/tests/Containerfile", "apps/web/pnpm-workspace.yaml",
                "apps/web/src/lib/OAuth2Client.ts", "apps/web/src/lib/player/musicVideo.ts",
                "apps/web/src/routes/api/ready/+server.ts", "apps/web/src/routes/api/ready/+server.js",
                "apps/web/src/routes/home/+page.server.js", "apps/web/src/routes/home/+layout.server.mjs",
                "apps/web/src/lib/server/catalogue.ts", "apps/web/src/hooks.client.ts", "apps/web/src/env.ts",
                "apps/web/src/service-worker.ts", "apps/web/vite.config.ts", "apps/web/static/_headers",
                "apps/web/static/appearance-init.js", "apps/web/static/placeholder-artwork.svg",
                "apps/web/static/nested/example.html", "apps/web/tests/accessibility-axe.spec.ts",
                "docs/adr/0015-standard-s3-storage-boundary.md", "docs/production-database-bootstrap.md",
                "scripts/account_export.py", "workers/api/tests/support/disposable_accounts.rs",
                "workers/api/src/playlist_import_preview.rs", "workers/stream/src/range.rs",
                "workers/stream/src/yenc.rs", "workers/new-worker/src/unclear.rs",
            ),
            "T1": (
                "README.md", "docs/authors.md", "docs/artwork.md", "apps/web/static/icons/icon-192.png",
                "workers/stream/src/choose.rs",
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

    def test_secret_bearing_workflow_inputs_are_never_ordinary(self):
        # Source scopes exercised by privileged fixture, staging and deployment jobs.
        roots = ("apps/web/src", "apps/web/tests", "workers/ingest", "fixtures/cc0", "e2e", "ci", "bin")
        tracked = subprocess.check_output(["git", "ls-files", "-z", "--", *roots], cwd=ROOT)
        paths = tracked.decode("utf-8").split("\0")[:-1]
        self.assertTrue(paths)
        ordinary = [pattern.split("/") for pattern in POLICY["tiers"]["ordinary"]]
        for path in paths:
            self.assertFalse(any(matches(pattern, path.split("/")) for pattern in ordinary), path)
