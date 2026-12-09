import AxeBuilder from '@axe-core/playwright';
import { expect, test as base, type Page } from '@playwright/test';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { mkdir } from 'node:fs/promises';
import { LIBRARY_AUTH_CONTEXT_KEY, LIBRARY_SAVED_KEY } from '../../src/lib/library/cache.js';
import { installAccountLibrary } from '../fixtures/account-library-mock.js';
import { installCatalogueMocks, tracks } from '../fixtures/catalogue-mocks.js';
import { withIsolatedViteFixture } from '../vite-fixture.helpers.js';

const webRoot = decodeURIComponent(new URL('../../', import.meta.url).pathname);
const shotDir = process.env['SHOT_DIR'];
const test = base.extend<object, { origin: string }>({
	origin: [async ({}, use) => {
		await withIsolatedViteFixture({
			configFile: false,
			mode: 'browser-fixtures',
			root: `${webRoot}tests/fixtures/playlist/`,
			publicDir: `${webRoot}static`,
			resolve: { alias: { '#lib': `${webRoot}src/lib`, '$app/env/public': `${webRoot}tests/fixtures/library-public-env.ts`, '$app/navigation': `${webRoot}tests/fixtures/playlist/navigation.ts` } },
			plugins: [svelte({ configFile: false, compilerOptions: { runes: true } })],
			server: { host: '127.0.0.1', port: 0, fs: { allow: [webRoot] } }
		}, use);
	}, { scope: 'worker' }]
});

/** Four tracks that resolve (four different covers), one the catalogue refuses and one id nobody knows. */
const mixed = [0, 3, 4, 7, 2].map((n) => tracks[n]!.mbid).concat('4000ffff-0000-4000-8000-00000000ffff');
const playlist = (id: string, title: string, trackIds: string[]) => ({ kind: 'playlist', id, title, subtitle: 'Playlist', artPath: null, savedAt: 1, trackIds });

async function open(page: Page, origin: string, id: string, items: object[] = [playlist('mix', 'Late night drive', mixed), playlist('empty', 'Fresh start', [])]) {
	await installCatalogueMocks(page);
	await installAccountLibrary(page, items);
	await page.addInitScript(({ context, key, value }) => {
		sessionStorage.setItem(context, 'acct');
		localStorage.setItem(`${key}.acct`, JSON.stringify(value));
	}, { context: LIBRARY_AUTH_CONTEXT_KEY, key: LIBRARY_SAVED_KEY, value: items });
	await page.goto(`${origin}?id=${id}`);
}
const stored = (page: Page) => page.evaluate((key) => JSON.parse(localStorage.getItem(`${key}.acct`) ?? '[]') as Array<{ id: string; title: string; trackIds: string[] }>, LIBRARY_SAVED_KEY);

test('a playlist shows what resolves, dims what cannot play and lets any row be removed', async ({ page, origin }) => {
	await open(page, origin, 'mix');
	await expect(page.getByRole('heading', { level: 1, name: 'Late night drive' })).toBeVisible();
	await expect(page.getByText('6 songs')).toBeVisible();
	const list = page.getByRole('list', { name: 'Late night drive tracks' });
	await expect(list.getByRole('button', { name: 'Play Northern Drift' })).toBeVisible();
	await expect(list.getByRole('listitem')).toHaveCount(6);
	await expect(list.getByRole('listitem').filter({ hasText: 'Unavailable track' })).toHaveCount(2);
	await expect(page.getByRole('button', { name: /^Request / })).toHaveCount(0);
	await expect(page.getByRole('button', { name: 'Play Late night drive' })).toBeEnabled();
	await list.getByRole('button', { name: 'More options for Unavailable track' }).first().click();
	await page.getByRole('menuitem', { name: 'Remove from this playlist' }).click();
	await expect(list.getByRole('listitem')).toHaveCount(5);
	expect((await stored(page)).find((item) => item.id === 'mix')?.trackIds).toEqual([...mixed.slice(0, 4), mixed[5]]);
	const { violations } = await new AxeBuilder({ page }).analyze();
	expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual([]);
});

test('an empty playlist points to search and an unknown one says so', async ({ page, origin }) => {
	await open(page, origin, 'empty');
	await expect(page.getByRole('link', { name: 'Find music' })).toHaveAttribute('href', '/search');
	await expect(page.getByRole('button', { name: 'Nothing to play yet' })).toBeDisabled();
	await open(page, origin, 'nope');
	await expect(page.getByRole('heading', { name: 'We couldn’t find that playlist' })).toBeVisible();
});

test('renaming and deleting a playlist change the stored list', async ({ page, origin }) => {
	await open(page, origin, 'mix');
	await page.getByRole('button', { name: 'More options', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Rename' }).click();
	await page.getByRole('textbox', { name: 'Playlist name' }).fill('Morning run');
	await page.keyboard.press('Enter');
	await expect(page.getByRole('heading', { level: 1, name: 'Morning run' })).toBeVisible();
	expect((await stored(page)).map((item) => item.title)).toContain('Morning run');
	await page.getByRole('button', { name: 'More options', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Delete' }).click();
	await page.getByRole('dialog').getByRole('button', { name: 'Cancel' }).click();
	expect(await stored(page)).toHaveLength(2);
	await page.getByRole('button', { name: 'More options', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Delete' }).click();
	await page.getByRole('dialog').getByRole('button', { name: 'Delete' }).click();
	await expect.poll(() => page.evaluate(() => (window as unknown as { __went?: string }).__went)).toBe('/library');
	expect((await stored(page)).map((item) => item.id)).toEqual(['empty']);
});

test('Create playlist asks for a name, saves it and goes to its page', async ({ page, origin }) => {
	await open(page, origin, 'empty');
	await page.getByRole('button', { name: 'Create playlist' }).click();
	await page.getByRole('textbox', { name: 'Name' }).fill('Road trip');
	await page.getByRole('button', { name: 'Create', exact: true }).click();
	const created = (await stored(page)).find((item) => item.title === 'Road trip');
	expect(created?.trackIds).toEqual([]);
	await expect.poll(() => page.evaluate(() => (window as unknown as { __went?: string }).__went)).toBe(`/playlist/${created?.id}`);
});

for (const [name, viewport, touch, scale] of [['desktop', { width: 1440, height: 900 }, false, 1], ['foldable', { width: 945, height: 900 }, false, 2], ['phone', { width: 390, height: 844 }, true, 1]] as const) {
	test(`screenshot ${name}`, async ({ browser, origin }) => {
		test.skip(!shotDir, 'set SHOT_DIR to write screenshots');
		await mkdir(shotDir!, { recursive: true });
		const context = await browser.newContext({ viewport, hasTouch: touch, isMobile: touch, deviceScaleFactor: scale, colorScheme: 'dark' });
		const page = await context.newPage();
		const settle = () => page.evaluate(async () => {
			await document.fonts.ready;
			await Promise.all([...document.images].map((img) => img.decode().catch(() => undefined)));
		});
		await open(page, origin, 'mix');
		await expect(page.getByRole('listitem').first()).toBeVisible();
		await settle();
		await page.screenshot({ path: `${shotDir}/playlist-tracks-${name}.png`, fullPage: true });
		await page.getByRole('button', { name: 'More options', exact: true }).click();
		await page.screenshot({ path: `${shotDir}/playlist-menu-${name}.png` });
		await page.getByRole('menuitem', { name: 'Delete' }).click();
		await page.screenshot({ path: `${shotDir}/playlist-delete-${name}.png` });
		await open(page, origin, 'empty');
		await expect(page.getByRole('link', { name: 'Find music' })).toBeVisible();
		await page.screenshot({ path: `${shotDir}/playlist-empty-${name}.png`, fullPage: true });
		await page.getByRole('button', { name: 'Create playlist' }).click();
		await page.screenshot({ path: `${shotDir}/playlist-create-${name}.png` });
		await context.close();
	});
}
