import { fileURLToPath } from 'node:url';

const webDir = fileURLToPath(new URL('../../apps/web', import.meta.url));
const webTestsDir = fileURLToPath(new URL('../../apps/web/tests', import.meta.url));

export function buildPilotPlaywrightConfig(env = process.env) {
	const baseURL = env['NNTUNE_VERIFY_BASE_URL'] ?? 'http://localhost:4173';
	const externalTarget = Boolean(env['NNTUNE_VERIFY_BASE_URL']);
	return {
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
				reuseExistingServer: false,
				timeout: 180_000
			}
	};
}

export function buildBaselinePlaywrightConfig(env = process.env) {
	const baseURL = env['NNTUNE_VERIFY_BASE_URL'];
	if (!baseURL) {
		throw new Error('NNTUNE_VERIFY_BASE_URL must be set for baseline comparison runs');
	}
	return {
		testDir: webTestsDir,
		snapshotPathTemplate: '{testDir}/__snapshots__/{testFilePath}/{arg}{-projectName}-{platform}{ext}',
		use: {
			baseURL,
			trace: 'retain-on-failure'
		},
		webServer: undefined
	};
}
