from pathlib import Path
import unittest

import yaml

from review_tier import classify

ROOT = Path(__file__).resolve().parents[2]
POLICY = yaml.safe_load((ROOT / ".github/review-tiers.yml").read_text())


class ReviewTierTest(unittest.TestCase):
    def assert_floor(self, tier, paths):
        for path in paths:
            with self.subTest(path=path):
                self.assertEqual(classify([path], POLICY), tier)

    def test_security_boundaries(self):
        self.assert_floor("T0", (
            # Review admission, install, deploy and migration inputs.
            ".github/review-tiers.yml", ".github/scripts/review_tier.py",
            ".github/rulesets/main.json", ".github/workflows/ci.yml",
            ".github/workflows/deploy-production.yml", ".github/worker-toolchain.json",
            ".github/scripts/check_worker_upload.py", "ci/staging_admission.py",
            "e2e/scripts/enforce-journey-evidence.mjs", "fixtures/cc0/publish.py",
            "migrations/manifest.toml", "migrations/0064_mb_cc0_refresh_state.sql",
            "containers/mb-import/mirror-approvals.json", "workers/api/Cargo.lock",
            "workers/api/tests/.cargo/config.toml", "workers/api/tests/sql/query.rs",
            # Session and entitlement enforcement.
            "workers/api/src/native_rest.rs", "workers/api/src/magic_redemption.rs",
            "workers/api/src/handlers.rs", "workers/api/src/worker_entry.rs",
            "workers/api/src/plan_limits.rs", "workers/api/src/billing.rs",
            "workers/api/src/paid_invite_billing.rs", "workers/api/src/webauthn.rs",
            "workers/ingest/src/caller_auth.rs", "apps/web/src/lib/OAuth2Client.ts",
            "apps/web/src/lib/api/client.ts", "apps/web/src/lib/library/cache.ts",
            # Credentials, member data and private playback.
            "workers/api/src/account_deletion.rs", "scripts/account_export.py",
            "workers/api/src/listen_history_controls.rs", "workers/api/src/rotation.rs",
            "crates/nntune-core/src/s3_signing.rs", "crates/nntune-core/src/digest_enrollment.rs",
            "workers/api/src/private_browser_receipt.rs", "workers/stream/src/enrolled_playback/route/worker.rs",
            # Access, privacy and request trust boundaries.
            "apps/web/wrangler.toml", "apps/web/static/_headers", "apps/web/static/rum-init.js",
            "apps/web/src/hooks.server.ts", "apps/web/src/routes/+layout.server.ts",
            "apps/web/src/routes/api/ready/+server.ts", "apps/web/src/routes/home/+page.server.js",
            "apps/web/src/routes/home/+layout.server.mjs", "workers/mb/src/art/upstream.rs",
        ))

    def test_ordinary_paths(self):
        self.assert_floor("T1", (
            "README.md", "apps/web/README.md", "docs/authors.md",
            "docs/adr/0015-standard-s3-storage-boundary.md", "docs/design/player.md",
            "apps/web/src/lib/design/tokens.css", "apps/web/src/lib/design/tokens.test.ts",
            "apps/web/src/lib/player/VolumeControls.svelte", "apps/web/static/placeholder-artwork.svg",
            "apps/web/tests/accessibility-axe.spec.ts", "e2e/tests/player-seek.spec.ts",
            ".github/scripts/test_ci_pnpm_retry.py", ".github/scripts/docs_link_lint.py",
            "workers/stream/src/yenc.rs", "workers/ingest/src/audio_grouping.rs",
            "crates/nntune-core/tests/flac_boundaries.rs", "containers/genre-extract/extract.py",
            "fixtures/subsonic/getAlbum.json", "scripts/genre_root_coverage.py",
        ))

    def test_highest_floor_applies_across_paths(self):
        paths = ["workers/api/src/session.rs", "README.md"]
        self.assertEqual(classify(paths, POLICY), "T0")
        self.assertEqual(classify(paths[::-1], POLICY), "T0")
        self.assertEqual(classify([], POLICY), "T0")
        self.assert_floor("T0", ("unexpected/new-root.rs", "workers/../foo.rs"))
