import { fileURLToPath } from 'node:url';
import { test as base, expect, type Page, type Route } from '@playwright/test';
import { preview, type Connect } from 'vite';
import { PRIVATE_MUSIC } from '../../../../e2e/helpers/private-music-journey.js';
import { refusals } from '../fixtures/api-refusals.js';

export const fixtureCookie = 'private_music_fixture_session';
export function hasFixtureSession(cookie: string | null, account: string) {
	return cookie?.split('; ').includes(`${fixtureCookie}=${account}`) ?? false;
}

export function serveFlac(route: Route, body: Buffer) {
	return serveRangedAudio(route, body, 'audio/flac');
}

export function serveRangedAudio(route: Route, body: Buffer, contentType: 'audio/flac' | 'audio/wav') {
	const range = /^bytes=(\d+)-(\d*)$/.exec(route.request().headers()['range'] ?? '');
	const start = range ? Number(range[1]) : 0;
	const end = range?.[2] ? Math.min(Number(range[2]), body.length - 1) : body.length - 1;
	if (start > end) return route.fulfill({ status: 416, headers: { 'content-range': `bytes */${body.length}` } });
	return route.fulfill({
		status: range ? 206 : 200, contentType, body: body.subarray(start, end + 1),
		headers: { 'accept-ranges': 'bytes', ...(range && { 'content-range': `bytes ${start}-${end}/${body.length}` }) }
	});
}

export function flacRange(rangeHeader: string | undefined, body: Buffer) {
	const range = /^bytes=(\d+)-(\d*)$/.exec(rangeHeader ?? '');
	const start = range ? Number(range[1]) : 0;
	const end = range?.[2] ? Math.min(Number(range[2]), body.length - 1) : body.length - 1;
	if (start > end) return { status: 416, start, bytes: body.subarray(0, 0), headers: { 'content-range': `bytes */${body.length}` } };
	const headers: Record<string, string> = { 'accept-ranges': 'bytes' };
	if (range) headers['content-range'] = `bytes ${start}-${end}/${body.length}`;
	return { status: range ? 206 : 200, start, bytes: body.subarray(start, end + 1), headers };
}

export const test = base.extend<{ origin: string; privateMediaMiddleware?: Connect.NextHandleFunction; privateMediaPort: number }>({
	serviceWorkers: 'block',
	privateMediaMiddleware: undefined,
	privateMediaPort: [0, { option: true }],
	origin: async ({ privateMediaMiddleware, privateMediaPort }, use) => {
		const previous = process.env['PUBLIC_BROWSER_PLAYBACK'];
		process.env['PUBLIC_BROWSER_PLAYBACK'] = '1';
		const server = await preview({
			root: fileURLToPath(new URL('../../', import.meta.url)), mode: 'browser-fixtures',
			plugins: privateMediaMiddleware ? [{
				name: 'private-media-fixture',
				configurePreviewServer(server) { server.middlewares.use(privateMediaMiddleware); }
			}] : [],
			preview: { host: '127.0.0.1', port: privateMediaPort, strictPort: true }
		}).finally(() => {
			if (previous === undefined) delete process.env['PUBLIC_BROWSER_PLAYBACK'];
			else process.env['PUBLIC_BROWSER_PLAYBACK'] = previous;
		});
		try {
			const address = server.httpServer.address();
			if (!address || typeof address === 'string') throw new Error('Missing private fixture TCP address');
			await use(`http://127.0.0.1:${address.port}`);
		} finally {
			await server.close();
		}
	}
});

export function pinEndOfTrackAdvance(page: Page) {
	return page.addInitScript(() => { (globalThis as { __nntuneEarlyTransition?: boolean }).__nntuneEarlyTransition = false; });
}

export const privateListeningRefusal = refusals['private-listening'].body;

export function queuedPlayName(title: string) {
	return new RegExp(`^Play ${title.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}( — |$)`);
}

export async function playQueuedTrack(page: Page, origin: string, title: string) {
	const play = page.getByTestId(PRIVATE_MUSIC.player.queueItem).getByRole('button', { name: queuedPlayName(title) });
	const [response] = await Promise.all([
		page.waitForResponse(origin + PRIVATE_MUSIC.player.plays),
		play.click()
	]);
	return response;
}

export function expectPlaybackRefusal(page: Page) {
	return expect(page.getByRole('status').and(page.getByTestId('queue-announcement')))
		.toHaveText('Could not start playback.');
}

export function observeMediaSources(page: Page) {
	return page.evaluateHandle(() => {
		const seen = new Set<string>();
		const selector = 'audio[src], audio source[src]';
		const record = (node: Element) => {
			if (node.matches(selector)) seen.add(node.getAttribute('src')!);
			node.querySelectorAll(selector).forEach((source) => seen.add(source.getAttribute('src')!));
		};
		record(document.documentElement);
		new MutationObserver((entries) => {
			for (const entry of entries) {
				if (entry.target instanceof Element && entry.target.matches('audio, audio source')) {
					if (entry.oldValue) seen.add(entry.oldValue);
					record(entry.target);
				}
				for (const node of [...entry.addedNodes, ...entry.removedNodes]) {
					if (node instanceof Element) record(node);
				}
			}
		}).observe(document, { childList: true, subtree: true, attributeFilter: ['src'], attributeOldValue: true });
		return seen;
	});
}
