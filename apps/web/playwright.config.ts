import { defineConfig } from '@playwright/test';

// Quarantined flakes (owner rule: flaky tests never block a release). The required
// web-e2e run ignores them; one warning-only CI step runs just them.
const quarantined = ['**/library-queue-reload.spec.ts', '**/library-compact-presentation.spec.ts'];
const quarantineOnly = process.env['NNTUNE_E2E_QUARANTINE'] === 'only';

export default defineConfig({
	testDir: './tests',
	...(quarantineOnly ? { testMatch: quarantined } : { testIgnore: quarantined }),
	snapshotPathTemplate: '{testDir}/__snapshots__/{testFilePath}/{arg}{-projectName}-{platform}{ext}',
	reporter: process.env['NNTUNE_E2E_HTML_REPORT'] === 'true' ? [['dot'], ['html']] : undefined,
	use: { baseURL: 'http://localhost:4173', trace: 'retain-on-failure' },
	webServer: {
		command: 'pnpm build --mode browser-fixtures && pnpm preview --port 4173 --strictPort',
		port: 4173,
		reuseExistingServer: !process.env['CI'],
		timeout: 180_000
	}
});
