from pathlib import Path
import subprocess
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
            ".github/scripts/gitleaks_history.sh",
            ".github/rulesets/main.json", ".github/workflows/ci.yml",
            ".github/workflows/deploy-production.yml", ".github/worker-toolchain.json",
            ".github/scripts/check_worker_upload.py", "ci/staging_admission.py",
            ".github/scripts/test_review_tier.py", ".github/scripts/check_web_bundle_budget.py",
            ".github/scripts/check_web_initial_js.py", "fixtures/cc0/publish.py",
            "docs/AGENTS.md", "progress/x/CLAUDE.md", "crates/nntune-test-music-source/AGENTS.md",
            "docs/AGENTS.override.md", "crates/nntune-test-music-source/.claude/commands/setup.md",
            "migrations/manifest.toml", "migrations/0064_mb_cc0_refresh_state.sql",
            "containers/mb-import/mirror-approvals.json", "workers/api/Cargo.lock",
            "workers/api/tests/.cargo/config.toml", "workers/api/tests/sql/query.rs",
            # Session and entitlement enforcement.
            "workers/api/src/native_rest.rs", "workers/api/src/magic_redemption.rs",
            "workers/api/src/handlers.rs", "workers/api/src/worker_entry.rs",
            "workers/api/src/plan_limits.rs", "workers/api/src/billing.rs",
            "workers/api/src/paid_invite_billing.rs", "workers/api/src/webauthn.rs",
            "workers/api/src/subsonic_http.rs", "workers/ingest/src/newznab.rs",
            "workers/ingest/src/caller_auth.rs", "apps/web/src/lib/OAuth2Client.ts",
            "apps/web/src/lib/api/client.ts", "apps/web/src/lib/library/cache.ts",
            "workers/api/src/subsonic_config.rs", "workers/api/src/b64.rs",
            "workers/api/src/magic_redemption/postgres_tests.rs",
            # Credentials, member data and private playback.
            "workers/api/src/account_deletion.rs", "scripts/account_export.py",
            "workers/api/src/listen_history_controls.rs", "workers/api/src/rotation.rs",
            "workers/api/src/library.rs", "workers/api/src/preference_rows.rs",
            "workers/api/src/taste_signal.rs", "workers/api/src/realtime_presence.rs",
            "workers/api/src/meter_sink.rs", "workers/stream/src/meter_sink.rs",
            "workers/api/src/original_source.rs", "crates/nntune-core/src/original_source.rs",
            "workers/stream/src/pool.rs", "workers/ingest/src/indexer_fetch.rs",
            "workers/api/src/request_fulfilment/postgres.rs",
            "workers/api/src/request_fulfilment/review.rs",
            "workers/api/src/request_fulfilment/pull.rs", "workers/api/src/request_fulfilment/handoff.rs",
            "crates/nntune-core/src/s3_signing.rs", "crates/nntune-core/src/digest_enrollment.rs",
            "crates/nntune-core/src/transcode.rs", "workers/stream/src/yenc.rs",
            "crates/nntune-ssrf-guard/tests/ssrf_boundaries.rs", "crates/nntune-core/tests/envelope_range.rs",
            "workers/api/src/private_browser_receipt.rs", "workers/stream/src/enrolled_playback/route/worker.rs",
            # Access, privacy and request trust boundaries.
            "apps/web/wrangler.toml", "apps/web/static/_headers", "apps/web/static/rum-init.js",
            "apps/web/src/app.html", "apps/web/static/appearance-init.js", "apps/web/src/lib/signed-in-email.ts",
            "apps/web/static/placeholder-artwork.svg", "apps/web/static/icons/example.svg", "apps/web/static/fonts/example.js",
            "apps/web/src/routes/search/+page.ts", "apps/web/src/routes/example/+layout.ts",
            "apps/web/src/hooks.server.ts", "apps/web/src/routes/+layout.server.ts",
            "apps/web/src/routes/api/ready/+server.ts", "apps/web/src/routes/home/+page.server.js",
            "apps/web/src/routes/home/+layout.server.mjs", "workers/mb/src/art/upstream.rs",
            "workers/mb/src/lib.rs", "workers/stream/src/lib.rs", "workers/ingest/src/rate_limit.rs",
            # Protected runners, operative runbooks and filtered MusicBrainz import.
            "workers/api/check_hyperdrive_cache.sh", "workers/api/tests/api_acceptance.py",
            "workers/api/tests/test_api_acceptance.py",
            "workers/observability/runtime.mjs", "containers/mb-import/live_projection.py",
            "containers/mb-import/etl.py", "containers/mb-import/live_job.py", "containers/mb-import/refresh.py",
            "docs/adr/0015-standard-s3-storage-boundary.md", "docs/design/passkey-management.md",
            "docs/design/verified-email-change.md", "docs/deletion-grace-period-copy-deck.md",
            "docs/design/catalogue/list-layout.md", "docs/guides/catalogue/import.json",
            "docs/runbook-observability.md",
            "progress/nntunev2-rank-158/window-3.md",
            "docs/production-launch.md", "docs/key-rotation.md",
            "docs/production-database-bootstrap.md", "docs/database-restore-runbook.md",
            "docs/ops/production-playback-arm.md", "docs/ops/first-release-recovery-example.md",
            ".github/scripts/test_ci_coverage.py", ".github/scripts/test_workflow_pr_shas.py",
            "docs/example/pyproject.toml", "docs/example/requirements.txt",
            "workers/api/tests/apiKey.rs", "workers/api/tests/signIn.rs", "workers/api/tests/permission.rs",
            "workers/api/tests/test_sign_url.py", "workers/api/tests/test_signed_url.py",
            "workers/stream/tests/test_signedUrl.rs",
            "workers/api/tests/authtoken.py", "workers/stream/tests/accesstoken.rs",
            "workers/api/tests/appauth.py", "workers/api/tests/appsecret.py",
            "workers/api/tests/appcredential.py",
            "apps/web/src/lib/authGuard.test.ts", "apps/web/src/lib/sessionStore.test.ts",
            "apps/web/src/lib/tokenRefresh.test.ts", "apps/web/src/lib/credentialRotation.test.ts",
            "apps/web/src/lib/design/tokens.css", "apps/web/src/lib/design/tokens.test.ts",
        ))

    def test_ordinary_paths(self):
        self.assert_floor("T1", (
            "README.md", "apps/web/README.md", "docs/authors.md", "docs/guides/catalogue/import.md",
            "apps/web/src/lib/design/icons.test.ts", "apps/web/src/lib/design/strings.test.ts",
            "apps/web/src/lib/design/keyboard.test.ts",
            "apps/web/static/icons/icon-192.png", "apps/web/static/fonts/figtree-latin-400-normal.woff2",
            "e2e/README.md", ".github/scripts/test_docs_link_lint.py",
            "workers/stream/tests/choose-slice-acceptance.md",
            "crates/nntune-core/tests/flac_boundaries.rs", "containers/genre-extract/extract.py",
            "fixtures/subsonic/getAlbum.json", "scripts/genre_root_coverage.py",
        ))

    def test_credential_bearing_workflow_inputs(self):
        # CI fixture suites and staging journeys execute these inputs with credentials.
        roots = (
            "apps/web/src", "apps/web/tests", "apps/web/playwright.config.ts",
            "workers/ingest/src", "workers/ingest/tests", "crates/nntune-core/src",
            "crates/nntune-logging/src", "crates/nntune-ssrf-guard/src",
            "crates/nntune-test-fixtures/src", "crates/nntune-test-nntp/src", "fixtures/cc0",
            "e2e", "ci", "bin",
        )
        tracked = subprocess.check_output(["git", "ls-files", "-z", "--", *roots], cwd=ROOT)
        paths = tracked.decode("utf-8").split("\0")[:-1]
        self.assertIn("e2e/playwright.config.ts", paths)
        self.assertIn("e2e/helpers/private-staging-fixture.ts", paths)
        # Source-local Vitest specs run in web-checks, outside the Playwright runner.
        for path in paths:
            if path.startswith("apps/web/src/") and path.endswith((".css", ".test.ts")):
                continue
            if not path.endswith("/README.md"):
                self.assert_floor("T0", (path,))

    def test_highest_floor_applies_across_paths(self):
        paths = ["workers/api/src/session.rs", "README.md"]
        self.assertEqual(classify(paths, POLICY), "T0")
        self.assertEqual(classify(paths[::-1], POLICY), "T0")
        self.assertEqual(classify([], POLICY), "T0")
        self.assert_floor("T0", ("unexpected/new-root.rs", "workers/new-worker/src/lib.rs", "workers/../foo.rs"))
