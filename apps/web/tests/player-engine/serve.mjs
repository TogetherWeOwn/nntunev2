// Serves the committed engine artifact, a bundle of the page-side client and a bare fixture page.
// Started by player-engine.playwright.config.ts; the bundle goes to a private temp directory.
import { createServer } from 'node:http';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { extname, join, normalize } from 'node:path';
import { fileURLToPath } from 'node:url';
import { build } from 'vite';

const here = fileURLToPath(new URL('.', import.meta.url));
const appRoot = join(here, '..', '..');
const staticRoot = join(appRoot, 'static');
const out = mkdtempSync(join(tmpdir(), 'nntune-engine-test-'));
const port = Number(process.env.PLAYER_ENGINE_TEST_PORT ?? 4183);

await build({
	root: appRoot,
	configFile: false,
	logLevel: 'warn',
	build: { lib: { entry: 'src/lib/player/engine/index.ts', formats: ['es'], fileName: () => 'engine.mjs' }, outDir: out, emptyOutDir: true, minify: false }
});

const types = { '.js': 'text/javascript', '.mjs': 'text/javascript', '.wasm': 'application/wasm', '.json': 'application/json', '.html': 'text/html' };

const server = createServer((req, res) => {
	const path = new URL(req.url, 'http://x').pathname;
	let file;
	if (path === '/') file = join(here, 'page.html');
	else if (path === '/engine.mjs') file = join(out, 'engine.mjs');
	else if (path === '/support.mjs') file = join(here, 'support.mjs');
	else if (path === '/bench.mjs') file = join(here, 'bench.mjs');
	else if (path.startsWith('/player-engine/') && !normalize(path).includes('..')) file = join(staticRoot, path);
	else if (path.startsWith('/bench/') && process.env.PLAYER_ENGINE_BENCH_DIR && !normalize(path).includes('..')) file = join(process.env.PLAYER_ENGINE_BENCH_DIR, path.slice('/bench/'.length));
	try {
		if (!file) throw new Error('not found');
		res.writeHead(200, { 'content-type': types[extname(file)] ?? 'application/octet-stream', 'cache-control': 'no-store' });
		res.end(readFileSync(file));
	} catch {
		res.writeHead(404).end();
	}
});

const stop = () => {
	server.close();
	rmSync(out, { recursive: true, force: true });
	process.exit(0);
};
process.on('SIGTERM', stop);
process.on('SIGINT', stop);
server.listen(port, '127.0.0.1');
