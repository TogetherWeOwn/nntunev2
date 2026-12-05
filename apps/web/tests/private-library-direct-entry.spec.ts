import { readFileSync } from 'node:fs';
import { expect } from '@playwright/test';
import { PRIVATE_MUSIC } from '../../../e2e/helpers/private-music-journey.js';
import { fixtureCookie, hasFixtureSession, observeMediaSources, test } from './helpers/private-music-fixture.js';

test('a signed-in invitee can open Library directly and queue a track without playback', async ({
	page, context, origin
}) => {
	const { library, player } = PRIVATE_MUSIC;
	const listener = 'synthetic-listener';
	const binding = 'A'.repeat(43);
	const track = { id: '00000000-0000-4000-8000-000000000001', title: 'Synthetic Prelude', duration_ms: 14_000 };
	const verifierPath = '/v1/me/likes/session';
	const visitedPaths = new Set<string>();
	const playbackRequests: string[] = [];
	page.on('framenavigated', (frame) => {
		if (frame === page.mainFrame()) visitedPaths.add(new URL(frame.url()).pathname);
	});
	await context.route('**/*', async (route) => {
		const request = route.request();
		const url = new URL(request.url());
		const path = url.pathname;
		if (path === player.plays || path.startsWith(`${player.plays}/`) || request.resourceType() === 'media') {
			playbackRequests.push(path);
			return route.abort();
		}
		if (url.origin !== origin || request.method() !== 'GET') return route.abort();
		if (path === library.api || path === verifierPath) {
			if (!hasFixtureSession(await request.headerValue('cookie'), listener)) return route.fulfill({ status: 401 });
			return path === library.api
				? route.fulfill({ headers: { 'x-nntune-session-binding': binding }, json: [track] })
				: route.fulfill({ json: { session_binding: binding } });
		}
		if (path.startsWith('/api/') || path.startsWith('/v1/')) return route.fulfill({ status: 404 });
		return route.continue();
	});
	await context.addCookies([{ name: fixtureCookie, value: listener, url: origin, httpOnly: true }]);

	const libraryUrl = origin + library.path;
	const response = await page.goto(libraryUrl);
	expect(response?.status()).toBe(200);
	const documentTimeOrigin = await page.evaluate(() => performance.timeOrigin);
	const mediaSources = await observeMediaSources(page);
	const rows = page.getByTestId(library.item);
	await expect(rows).toHaveCount(1);
	await expect(rows).toHaveAttribute(library.id, track.id);
	await expect(rows.getByRole('button', { name: track.title, exact: true })).toBeVisible();

	const queue = page.getByTestId(player.queueItem);
	await expect(queue).toHaveCount(0);
	await rows.getByRole('button', { name: `More actions for ${track.title}`, exact: true }).press('Enter');
	const add = page.getByRole('menuitem', { name: 'Add to queue', exact: true });
	await expect(add).toBeVisible();
	await page.keyboard.press('a');
	await expect(add).toBeFocused();
	await page.keyboard.press('Enter');

	await expect(queue).toHaveCount(1);
	await expect(queue).toBeVisible();
	await expect(queue).toHaveAttribute(player.queueId, track.id);
	await expect(page.getByTestId('queue-announcement')).toHaveText('Added 1 track (0 already queued)');
	await expect(page.locator('audio[src]:not([src=""]), audio source[src]:not([src=""])')).toHaveCount(0);
	await expect(page).toHaveURL(libraryUrl);
	expect([...visitedPaths]).toEqual([library.path]);
	expect(await page.evaluate(() => performance.timeOrigin)).toBe(documentTimeOrigin);
	expect(await mediaSources.evaluate((sources) => [...sources].filter(Boolean))).toEqual([]);
	expect(playbackRequests).toEqual([]);
});

test('Library reserves the toolbar and rows while cold assets load', async ({ page, origin }) => {
	const binding = 'A'.repeat(43);
	const listing = Promise.withResolvers<void>();
	const rowChunk = Promise.withResolvers<void>();
	const menuStyles = Promise.withResolvers<void>();
	const manifest = JSON.parse(readFileSync(new URL('../.svelte-kit/output/client/.vite/manifest.json', import.meta.url), 'utf8'));
	const rowAsset = `${origin}/${manifest['src/routes/library/TrackRows.svelte'].file}`;
	const menuAsset = '**/_app/immutable/assets/ContextMenu.*.css';
	const track = { id: '00000000-0000-4000-8000-000000000001', title: 'Synthetic Prelude' };
	await page.route(`${origin}/v1/me/likes/session`, (route) => route.fulfill({ json: { session_binding: binding } }));
	await page.route(`${origin}/v1/me/likes`, (route) => route.fulfill({ status: 503 }));
	await page.route(`${origin}/api/library`, async (route) => {
		await listing.promise;
		await route.fulfill({ headers: { 'x-nntune-session-binding': binding }, json: [track] });
	});
	await page.route(rowAsset, async (route) => { await rowChunk.promise; await route.continue(); });
	await page.route(menuAsset, async (route) => { await menuStyles.promise; await route.continue(); });

	// The idle warm-up requests the menu styles during hydration, before any click.
	const menuRequest = page.waitForRequest(menuAsset);
	await page.goto(`${origin}/library`);
	await expect(page.getByText('Loading your library…', { exact: true })).toBeVisible();
	await page.evaluate(() => document.fonts.ready);
	const toolbar = page.getByRole('group', { name: 'Library type' });
	const before = await toolbar.boundingBox();
	const listening = page.getByRole('button', { name: 'Private listening' });
	await expect(listening).toBeHidden();
	listing.resolve();
	await expect(listening).toBeVisible();
	await expect(page.getByText('Account likes are unavailable. Refresh the library to try again.')).toBeVisible();
	expect((await toolbar.boundingBox())!.y).toBeCloseTo(before!.y);

	const placeholder = page.locator('.nt-track-list-placeholder');
	await expect(placeholder).toBeVisible();
	const reserved = (await placeholder.boundingBox())!;
	rowChunk.resolve();
	const row = page.getByTestId(PRIVATE_MUSIC.library.item);
	await expect(row).toBeVisible();
	const filled = (await row.boundingBox())!;
	expect(filled.y).toBeCloseTo(reserved.y);
	expect(filled.height).toBeCloseTo(reserved.height);

	const actions = row.getByRole('button', { name: `More actions for ${track.title}` });
	await menuRequest;
	await actions.press('Enter');
	await page.keyboard.press('Escape');
	// Let the held stylesheet and the pending menu module settle before asserting,
	// so a pending open that ignored Escape would show its menu by now.
	const menuLoaded = page.waitForResponse(menuAsset);
	menuStyles.resolve();
	await menuLoaded;
	await page.evaluate(() => new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
	await expect(page.getByRole('menu')).toBeHidden();
	await expect(actions).toBeFocused();
	await actions.press('Enter');
	await expect(page.getByRole('menuitem', { name: 'Add to queue' })).toBeVisible();
});
