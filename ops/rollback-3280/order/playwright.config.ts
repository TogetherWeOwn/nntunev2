import { defineConfig } from '@playwright/test';
export default defineConfig({
	testDir: '.', workers: 1, timeout: 240_000, expect: { timeout: 30_000 }, reporter: [['list']], outputDir: process.env['RESULTS_DIR'],
	use: { viewport: { width: 1440, height: 1000 }, timezoneId: 'UTC', locale: 'en-GB', actionTimeout: 30_000, navigationTimeout: 60_000 }
});
