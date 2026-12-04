import { fileURLToPath } from 'node:url';
import { expect, test } from '@playwright/test';
import { withIsolatedViteFixture } from './vite-fixture.helpers.js';

test('retries when Vite loses an ephemeral port between probing and binding', async () => {
	const origins: string[] = [];
	await withIsolatedViteFixture({
		root: fileURLToPath(new URL('../', import.meta.url)),
		configFile: false,
		server: { host: '127.0.0.1', port: 0, ws: false },
		plugins: [{
			name: 'simulate-ephemeral-port-collision',
			configureServer({ httpServer }) {
				if (!httpServer) throw new Error('expected a fixture HTTP server');
				const listen = httpServer.listen;
				Object.assign(httpServer, {
					listen() {
						Object.assign(httpServer, { listen });
						queueMicrotask(() => httpServer.emit('error', { code: 'EADDRINUSE' }));
						return httpServer;
					}
				});
			}
		}]
	}, async (origin) => { origins.push(origin); });
	expect(origins).toEqual([expect.stringMatching(/^http:\/\/127\.0\.0\.1:[1-9]\d*$/)]);
});
