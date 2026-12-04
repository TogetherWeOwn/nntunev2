import { mkdtemp, rm } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { createServer, type InlineConfig } from 'vite';

export async function withIsolatedViteFixture(config: InlineConfig, use: (origin: string) => Promise<void>) {
	// Keep optimized dependencies within the web root's fs.allow, but do not
	// share optimizer metadata between fixture servers or Playwright workers.
	const cacheDir = await mkdtemp(fileURLToPath(new URL('../node_modules/.vite-fixture-', import.meta.url)));
	try {
		const server = await createServer({ ...config, cacheDir });
		try {
			try {
				await server.listen();
			} catch (error) {
				// Vite 8 probes an ephemeral port before binding it. Another
				// process can acquire it between those two operations.
				if (server.config.server.port !== 0 || !(error instanceof Error) ||
					!/^Port \d+ is already in use$/.test(error.message)) throw error;
				await server.listen();
			}
			const address = server.httpServer?.address();
			if (!address || typeof address === 'string') throw new Error('no fixture TCP address');
			await use(`http://127.0.0.1:${address.port}`);
		} finally {
			await server.close();
		}
	} finally {
		await rm(cacheDir, { recursive: true, force: true });
	}
}
