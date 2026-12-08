import { defineConfig } from '@playwright/test';

// Signed-in journeys against production, run only from the ops host with a
// short-lived session in NNTUNE_LIVE_STATE. Nothing here may capture the
// member's session: no trace, screenshot or video, and no session in git.
export default defineConfig({
  testDir: './live',
  timeout: 120_000,
  expect: { timeout: 15_000 },
  workers: 1,
  fullyParallel: false,
  retries: 0,
  reporter: [['line'], ['json', { outputFile: process.env.NNTUNE_LIVE_REPORT ?? 'live-report.json' }]],
  use: {
    baseURL: process.env.NNTUNE_LIVE_BASE ?? 'https://nntune.com',
    storageState: process.env.NNTUNE_LIVE_STATE,
    browserName: 'chromium',
    channel: 'chrome',
    headless: process.env.NNTUNE_LIVE_HEADED !== '1',
    launchOptions: {
      args: ['--autoplay-policy=no-user-gesture-required'],
      slowMo: Number(process.env.NNTUNE_LIVE_SLOWMO) || 0
    },
    trace: 'off',
    screenshot: 'off',
    video: 'off'
  }
});
