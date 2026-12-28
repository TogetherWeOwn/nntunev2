import { fileURLToPath } from 'node:url';
import { defineConfig } from './playwright.ts';

const webDir = fileURLToPath(new URL('../../apps/web', import.meta.url));
const baseURL = process.env['NNTUNE_VERIFY_BASE_URL'] ?? 'http://localhost:4173';
const externalTarget = Boolean(process.env['NNTUNE_VERIFY_BASE_URL']);

export default defineConfig({
	testDir: '.',
	testMatch: '**/*.spec.ts',
	fullyParallel: false,
	workers: 1,
	use: {
		baseURL,
		serviceWorkers: 'block',
		trace: 'retain-on-failure'
	},
	webServer: externalTarget
		? undefined
		: {
			command: 'pnpm build --mode browser-fixtures && pnpm preview --port 4173 --strictPort',
			cwd: webDir,
			port: 4173,
			reuseExistingServer: !process.env['CI'],
			timeout: 180_000
		}
});
