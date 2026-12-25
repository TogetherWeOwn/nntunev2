import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { fileURLToPath } from 'node:url';
import { type Browser, expect, test } from '@playwright/test';
import { build } from 'vite';
import { pinnedPage } from './pinned.mjs';

test.use({ launchOptions: { args: ['--autoplay-policy=no-user-gesture-required'] } });

const files = new URL('../../static/player-engine/', import.meta.url);
const { worklet, protocol } = JSON.parse(readFileSync(new URL('current.json', files), 'utf8'));
const types: Record<string, string> = { js: 'text/javascript', json: 'application/json', wasm: 'application/wasm' };

/**
 * Start the real engine the way the deploy checks a release that has 10% of the traffic.
 * As on Cloudflare, a request without the version override goes to the old version.
 */
async function check(browser: Browser, serveWorklet: { old: number; candidate: string }) {
	const requests: string[] = [];
	const server = createServer(({ url, headers }, response) => {
		const path = url!, pinned = headers['cloudflare-workers-version-overrides'] === 'nntune-web="candidate"';
		if (path === '/api/build') return response.writeHead(200, { 'content-type': types.json }).end('{}');
		requests.push(`${pinned ? 'candidate' : 'old'} ${path}`);
		if (!pinned && serveWorklet.old !== 200) return response.writeHead(serveWorklet.old).end();
		const type = pinned && path.endsWith(worklet) ? serveWorklet.candidate : types[path.split('.').pop()!];
		response.writeHead(200, { 'content-type': type }).end(readFileSync(new URL(path.replace('/player-engine/', ''), files)));
	});
	await new Promise<void>((resolve) => { server.listen(0, '127.0.0.1', resolve); });
	const bundle = await build({
		root: fileURLToPath(new URL('../../', import.meta.url)), configFile: false, logLevel: 'silent',
		build: { write: false, lib: { entry: 'src/lib/player/engine/index.ts', name: 'PlayerProbe', formats: ['iife'] } }
	}) as unknown as { output: { code: string }[] }[];
	const { context, page } = await pinnedPage(browser, 'candidate');
	try {
		await page.goto(`http://127.0.0.1:${(server.address() as AddressInfo).port}/api/build`);
		await page.evaluate(`${bundle[0]!.output[0]!.code}\nwindow.PlayerProbe = PlayerProbe;`);
		const result: string = await page.evaluate(async () => {
			const engine = await (window as any).PlayerProbe.loadEngine();
			await engine.begin();
			engine.dispose();
			return `started on protocol ${engine.protocol}`;
		}).catch(String);
		return { result, requests };
	} finally {
		await context.close();
		server.close();
	}
}

test('a release with a new worklet passes, and every engine file comes from it', async ({ browser }) => {
	const { result, requests } = await check(browser, { old: 404, candidate: 'text/javascript; charset=utf-8' });
	expect(requests).toContain(`candidate /player-engine/${worklet}`);
	expect(requests.filter((request) => request.startsWith('old'))).toEqual([]);
	expect(result).toBe(`started on protocol ${protocol}`);
});

test('a release whose worklet cannot load is refused, although the old one still can', async ({ browser }) => {
	const { result } = await check(browser, { old: 200, candidate: 'text/plain' });
	expect(result).toContain('worklet_failed');
});
