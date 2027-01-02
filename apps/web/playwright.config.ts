import { defineConfig } from '@playwright/test';

const dedicatedPort = process.env['NNTUNE_E2E_PORT'];
const host = dedicatedPort ? '127.0.0.1' : 'localhost';
const port = Number(dedicatedPort ?? 4173);
const baseURL = `http://${host}:${port}`;

export default defineConfig({
	testDir: './tests',
	snapshotPathTemplate: '{testDir}/__snapshots__/{testFilePath}/{arg}{-projectName}-{platform}{ext}',
	reporter: process.env['NNTUNE_E2E_HTML_REPORT'] === 'true' ? [['dot'], ['html']] : undefined,
	use: { baseURL, trace: 'retain-on-failure' },
	webServer: {
		command: `pnpm build --mode browser-fixtures && pnpm preview --host ${host} --port ${port} --strictPort`,
		url: baseURL,
		reuseExistingServer: !process.env['CI'],
		timeout: 180_000
	}
});
