import { defineConfig, devices } from '@playwright/test';
import { accessHeaders, stagingBaseUrl } from './helpers/access.js';

// STAGING_BASE_URL is set by whoever runs this journey (a local shell
// export, or CI when wired for a specific run) against a deployed target —
// production or a disposable preview. It is intentionally optional at
// config load: specs skip with a clear notice when no target is
// configured, and fail closed once it is. See e2e/README.md.
const baseURL = stagingBaseUrl('skip', 'config') ?? undefined;

// Validate the Access pair at startup when staging is configured
// (fail-closed before any request). Headers are deliberately NOT installed at
// context level: extraHTTPHeaders would attach the service token and session
// bearer to EVERY origin, including cross-origin subresources. Each spec
// scopes them to the staging origin via applyAccountToPage (origin-checked
// context.route), so fonts/analytics/stream URLs never see them.
accessHeaders();

export default defineConfig({
  testDir: './tests',
  // Ingest polling can take minutes; the ingest spec raises this further.
  timeout: 120_000,
  expect: { timeout: 15_000 },
  // One worker: journey specs each mint a fresh account, but serial execution
  // keeps staging logs and the usage meter deterministic per run.
  workers: 1,
  fullyParallel: false,
  retries: process.env.CI ? 1 : 0,
  // CI evidence is junit-only: the html reporter embeds step titles
  // (including fill values such as the BYOP password) as a base64 zip in
  // playwright-report/index.html, which would publish SYNTHETIC_NNTP_PASS
  // from a public repo on any failing job. junit.xml can still embed filled
  // secrets inside failure messages (e.g. toHaveValue Received strings), so
  // the workflow scrubs secret values from test-results/ before uploading.
  reporter: process.env.CI
    ? [['list'], ['junit', { outputFile: 'test-results/junit.xml', includeRetries: true }]]
    : [['list']],
  use: {
    baseURL,
    // Raw traces capture request headers/bodies (Access, session and NNTP
    // credentials); screenshots may expose account/provider details. Keep
    // CI evidence textual until a verified redaction path exists. Note:
    // Playwright still writes error-context.md snapshots (which render filled
    // input values) on page-test failure — a CI run of this journey must
    // delete those plus the whole playwright-report/ dir before uploading
    // (junit only).
    trace: 'off',
    screenshot: 'off',
  },
  projects: [
    {
      name: 'staging',
      use: { ...devices['Desktop Chrome'] },
    },
  ],
});
