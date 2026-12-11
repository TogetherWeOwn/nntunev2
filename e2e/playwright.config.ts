import { defineConfig, devices } from '@playwright/test';
import { accessHeaders, stagingBaseUrl } from './helpers/access.js';

const baseURL = stagingBaseUrl('skip', 'config') ?? undefined;

// No context-level extra HTTP headers: Playwright attaches them to every origin, cross-origin
// subresources included. Specs scope credentials to staging via applyAccountToPage.
accessHeaders();

export default defineConfig({
  testDir: './tests',
  timeout: 120_000,
  expect: { timeout: 15_000 },
  workers: 1,
  fullyParallel: false,
  retries: process.env.CI ? 1 : 0,
  // CI evidence is junit-only: the html reporter embeds step titles
  // (including fill values such as the BYOP password) as a base64 zip in
  // playwright-report/index.html, which would publish SYNTHETIC_NNTP_PASS
  // from a public repo on any failing job.
  reporter: process.env.CI
    ? [['list'], ['junit', { outputFile: 'test-results/junit.xml', includeRetries: true }]]
    : [['list']],
  use: {
    baseURL,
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
