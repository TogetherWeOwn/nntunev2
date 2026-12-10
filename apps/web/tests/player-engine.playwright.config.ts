import { defineConfig } from '@playwright/test';

// The engine runs in real browsers against the committed artifact. Port 4183, never 4173,
// so this cannot attach to somebody else's preview server.
const port = 4183;

export default defineConfig({
	testDir: './player-engine',
	testMatch: '**/*.fixture.ts',
	reporter: [['list']],
	timeout: 120_000,
	workers: 1,
	use: { baseURL: `http://127.0.0.1:${port}`, trace: 'retain-on-failure' },
	projects: [
		{
			name: 'chromium',
			use: { browserName: 'chromium', launchOptions: { args: ['--autoplay-policy=no-user-gesture-required'] } }
		},
		{
			name: 'firefox',
			use: { browserName: 'firefox', launchOptions: { firefoxUserPrefs: { 'media.autoplay.default': 0, 'media.autoplay.blocking_policy': 0 } } }
		},
		{ name: 'webkit', use: { browserName: 'webkit' } }
	],
	webServer: {
		command: 'node tests/player-engine/serve.mjs',
		cwd: decodeURIComponent(new URL('..', import.meta.url).pathname),
		env: { PLAYER_ENGINE_TEST_PORT: String(port) },
		port,
		reuseExistingServer: false,
		stdout: 'pipe',
		stderr: 'pipe',
		timeout: 60_000
	}
});
