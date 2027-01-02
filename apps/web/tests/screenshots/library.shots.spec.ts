import AxeBuilder from '@axe-core/playwright';
import { expect, test as base, type Page } from '@playwright/test';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { mkdir } from 'node:fs/promises';
import { LIBRARY_AUTH_CONTEXT_KEY, LIBRARY_SAVED_KEY } from '../../src/lib/library/cache.js';
import { installAccountLibrary } from '../fixtures/account-library-mock.js';
import { installApprovedDesignFixture } from '../fixtures/approved-design.js';
import { albums, artists, installCatalogueMocks } from '../fixtures/catalogue-mocks.js';
import { installPlaylistMocks, PlaylistApi } from '../fixtures/playlist-mocks.js';
import { visualBinding } from '../fixtures/signed-in-visual.js';
import { withIsolatedViteFixture } from '../vite-fixture.helpers.js';

const webRoot = decodeURIComponent(new URL('../../', import.meta.url).pathname);
const shotDir = process.env['SHOT_DIR'];
const test = base.extend<object, { origin: string }>({
	origin: [async ({}, use) => {
		await withIsolatedViteFixture({
			configFile: false,
			mode: 'browser-fixtures',
			root: `${webRoot}tests/fixtures/library-page/`,
			publicDir: `${webRoot}static`,
			resolve: { alias: { '#lib': `${webRoot}src/lib`, '$app/env/public': `${webRoot}tests/fixtures/library-public-env.ts`, '$app/navigation': `${webRoot}tests/fixtures/playlist/navigation.ts`, '$app/state': `${webRoot}tests/fixtures/library-page/state.ts` } },
			plugins: [svelte({ configFile: false, compilerOptions: { runes: true } })],
			server: { host: '127.0.0.1', port: 0, fs: { allow: [webRoot] } }
		}, use);
	}, { scope: 'worker' }]
});

const savedItems = [
	...albums.slice(0, 5).map((album, n) => ({ kind: 'album', id: album.mbid, title: album.title, subtitle: album.artist, artPath: `/v1/art/release-group/${album.mbid}/250`, savedAt: 10 + n })),
	...artists.slice(0, 3).map((artist, n) => ({ kind: 'artist', id: artist.mbid, title: artist.name, subtitle: 'Artist', artPath: `/v1/art/artist/${artist.mbid}/250`, savedAt: 20 + n })),
];
const playlistApi = () => new PlaylistApi({
	playlists: [
		{ id: 'mix', name: 'Late night drive' },
		{ id: 'run', name: 'Morning run', folder_id: 'f1' },
		{ id: 'focus', name: 'Focus', folder_id: 'f1' }
	],
	folders: [{ id: 'f1', name: 'Workouts' }]
});

async function open(page: Page, origin: string, items: object[] = savedItems, api = playlistApi()) {
	await installCatalogueMocks(page);
	await installAccountLibrary(page, items);
	await installPlaylistMocks(page, api);
	await page.addInitScript(({ context, key, value }) => {
		sessionStorage.setItem(context, 'acct');
		localStorage.setItem(`${key}.acct`, JSON.stringify(value));
	}, { context: LIBRARY_AUTH_CONTEXT_KEY, key: LIBRARY_SAVED_KEY, value: items });
	await page.goto(origin);
}

test('Your Library lists Liked Songs and saved items, filters by type and sorts', async ({ page, origin }) => {
	await open(page, origin);
	const titles = () => page.locator('main ul li').evaluateAll((rows) => rows.map((row) => row.querySelector('a')?.textContent));
	expect((await titles())[0]).toBe('Liked Songs');
	await expect(page.getByRole('link', { name: 'Liked Songs' })).toHaveAttribute('href', '/library/liked');
	await expect(page.getByRole('link', { name: 'Northern Drift' })).toHaveAttribute('href', `/album/${albums[0]!.mbid}`);

	await expect(page.getByRole('link', { name: 'Aurora Signals' })).toHaveAttribute('href', `/artist/${artists[0]!.mbid}`);
	await page.getByRole('button', { name: 'Albums' }).click();
	await expect(page.getByRole('button', { name: 'Albums' })).toHaveAttribute('aria-pressed', 'true');
	expect(await titles()).toHaveLength(5);
	await page.getByRole('combobox', { name: 'Sort by' }).selectOption('title');
	expect((await titles())[0]).toBe('Glass Harbor');
	await page.getByRole('button', { name: 'List', exact: true }).click();
	await expect(page.getByRole('link', { name: 'Glass Harbor' })).toBeVisible();
	await page.getByRole('button', { name: 'Playlists' }).click();
	const folder = page.getByRole('button', { name: /^Workouts/ });
	await expect(folder).toHaveAttribute('aria-expanded', 'false');
	expect(await titles()).toEqual(['Liked Songs', 'Late night drive']);
	await folder.click();
	expect(await titles()).toEqual(['Focus', 'Morning run', 'Liked Songs', 'Late night drive']);
	const { violations } = await new AxeBuilder({ page }).analyze();
	expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual([]);
});

test('an empty library has one action', async ({ page, origin }) => {
	await open(page, origin, [], new PlaylistApi());
	await expect(page.getByRole('link', { name: 'Find music' })).toHaveAttribute('href', '/search');
	await page.getByRole('button', { name: 'Albums' }).click();
	await expect(page.getByRole('link', { name: 'Find music' })).toBeVisible();
});

for (const [name, viewport, touch] of [['desktop', { width: 1440, height: 900 }, false], ['phone', { width: 390, height: 844 }, true]] as const) {
	test(`screenshot ${name}`, async ({ browser, origin }) => {
		test.skip(!shotDir, 'set SHOT_DIR to write screenshots');
		await mkdir(shotDir!, { recursive: true });
		const context = await browser.newContext({ viewport, hasTouch: touch, isMobile: touch, colorScheme: 'dark' });
		const page = await context.newPage();
		const settle = () => page.evaluate(async () => {
			await document.fonts.ready;
			await Promise.all([...document.images].map((img) => img.decode().catch(() => undefined)));
		});
		await open(page, origin);
		await expect(page.getByRole('link', { name: 'Liked Songs' })).toBeVisible();
		await settle();
		await page.screenshot({ path: `${shotDir}/library-grid-${name}.png`, fullPage: true });
		await page.getByRole('button', { name: 'List', exact: true }).click();
		await page.screenshot({ path: `${shotDir}/library-list-${name}.png`, fullPage: true });
		await open(page, origin, [], new PlaylistApi());
		await expect(page.getByRole('link', { name: 'Find music' })).toBeVisible();
		await page.screenshot({ path: `${shotDir}/library-empty-${name}.png`, fullPage: true });
		await context.close();
	});
}

for (const [name, viewport] of [['desktop', { width: 1440, height: 900 }], ['phone', { width: 390, height: 844 }]] as const) {
	test(`in the app shell ${name}`, async ({ browser }) => {
		test.skip(!shotDir, 'set SHOT_DIR to write screenshots');
		const context = await browser.newContext({ viewport, hasTouch: name === 'phone', isMobile: name === 'phone', colorScheme: 'dark', reducedMotion: 'reduce' });
		const page = await context.newPage();
		await installCatalogueMocks(page);
		await installPlaylistMocks(page, playlistApi());
		await installApprovedDesignFixture(page);
		await page.addInitScript((value) => localStorage.setItem('nntune.library.saved.v1.approved-design-fixture', JSON.stringify(value)), savedItems);
		await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: { session_binding: visualBinding } }));
		await page.goto('/library');
		await expect(page.getByRole('heading', { name: 'Your Library', level: 1 })).toBeVisible();
		await expect(page.getByRole('main').getByRole('link', { name: 'Glass Harbor' })).toBeVisible();
		await page.evaluate(() => document.fonts.ready);
		await page.waitForTimeout(500);
		await page.mouse.move(0, 0);
		await page.screenshot({ path: `${shotDir}/library-shell-${name}.png` });
		await context.close();
	});
}

test('playlist import previews a repeated song once and confirms both positions', async ({ page, origin }) => {
	await open(page, origin + '?import');
	const track = { trackName: 'Tide', artistName: 'Quartet', albumName: 'Night', trackUri: 'fixture:track:a' };
	const file = { playlists: [{ name: 'Road', items: [{ track }, { track }] }] };
	const names = { title: 'Tide', artist: 'Quartet', album: 'Night' };
	let confirmed: unknown;
	await page.route('**/v1/me/playlists/import/preview', async (route) => {
		expect(route.request().postDataJSON().rows).toEqual([names]);
		await route.fulfill({ json: { preview: 'receipt', rows: [{ match: 'not_found', choices: [] }] } });
	});
	await page.route('**/v1/me/playlists/import/confirm', async (route) => {
		confirmed = route.request().postDataJSON();
		await route.fulfill({ json: { id: 'mix', created: true } });
	});
	await page.getByLabel('Playlist file').setInputFiles({
		name: 'Playlist1.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(file))
	});
	await page.getByRole('button', { name: 'Preview' }).click();
	await expect(page.getByRole('heading', { name: 'Road' })).toBeVisible();
	expect(confirmed).toBeUndefined();
	await page.getByRole('button', { name: 'Import 2 rows' }).click();
	await expect.poll(() => confirmed).toMatchObject({ name: 'Road', preview: 'receipt', rows: [names, names] });
});
