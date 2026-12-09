import AxeBuilder from '@axe-core/playwright';
import { expect, test as base, type Page } from '@playwright/test';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { mkdir } from 'node:fs/promises';
import { installCatalogueMocks, tracks } from '../fixtures/catalogue-mocks.js';
import { withIsolatedViteFixture } from '../vite-fixture.helpers.js';

const webRoot = decodeURIComponent(new URL('../../', import.meta.url).pathname);
const shotDir = process.env['SHOT_DIR'];
const test = base.extend<object, { origin: string }>({
	origin: [async ({}, use) => {
		await withIsolatedViteFixture({
			configFile: false,
			mode: 'browser-fixtures',
			root: `${webRoot}tests/fixtures/track/`,
			publicDir: `${webRoot}static`,
			resolve: { alias: { '#lib': `${webRoot}src/lib`, '$app/env/public': `${webRoot}tests/fixtures/library-public-env.ts`, '$app/navigation': `${webRoot}tests/fixtures/playlist/navigation.ts` } },
			plugins: [svelte({ configFile: false, compilerOptions: { runes: true } })],
			server: { host: '127.0.0.1', port: 0, fs: { allow: [webRoot] } }
		}, use);
	}, { scope: 'worker' }]
});

/** The mock serves a member's own row only for a track that is in the catalogue; the other two are staged here. */
const available = tracks[0]!;
const unavailable = tracks[2]!;
const { available: _flag, ...unavailableRow } = unavailable;

async function open(page: Page, origin: string, variant: 'available' | 'unavailable' | 'missing' | 'failing') {
	await installCatalogueMocks(page);
	const row = variant === 'unavailable' ? unavailable : available;
	if (variant === 'unavailable') await page.route(`**/v1/tracks/${row.mbid}`, (route) => route.fulfill({ json: { ...unavailableRow, available: false } }));
	if (variant === 'missing') await page.route(`**/v1/tracks/${row.mbid}`, (route) => route.fulfill({ status: 404, json: { code: 'not_found', message: 'x', retryable: false } }));
	if (variant === 'failing') await page.route(`**/v1/tracks/${row.mbid}`, (route) => route.fulfill({ status: 503, headers: { 'x-request-id': '0123456789abcdef' }, json: { code: 'x', message: 'x', retryable: false } }));
	await page.goto(`${origin}?mbid=${row.mbid}`);
}

test('a song shows where it is from and plays', async ({ page, origin }) => {
	await open(page, origin, 'available');
	await expect(page.getByRole('heading', { level: 1, name: available.title })).toBeVisible();
	await expect(page.getByText('Song', { exact: true })).toBeVisible();
	const header = page.locator('header.collection');
	await expect(header.getByRole('link', { name: available.artist })).toHaveAttribute('href', `/artist/${available.artist_mbid}`);
	await expect(header.getByRole('link', { name: available.release })).toHaveAttribute('href', `/album/${available.release_mbid}`);
	await expect(page.getByRole('button', { name: `Play ${available.title}`, exact: true })).toBeEnabled();
	await expect(page.getByRole('list', { name: `${available.title} song` }).getByRole('listitem')).toHaveCount(1);
	const { violations } = await new AxeBuilder({ page }).analyze();
	expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual([]);
});

test('a song nobody can play offers Request instead of Play', async ({ page, origin }) => {
	await open(page, origin, 'unavailable');
	await expect(page.getByRole('heading', { level: 1, name: unavailable.title })).toBeVisible();
	await expect(page.getByRole('button', { name: /Play / })).toHaveCount(0);
	await page.getByRole('button', { name: `Request ${unavailable.title}` }).first().click();
	await expect(page.getByRole('status').filter({ hasText: 'Requested' }).first()).toBeVisible();
	const { violations } = await new AxeBuilder({ page }).analyze();
	expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual([]);
});

test('a missing or failed song says so in our own words', async ({ page, origin }) => {
	await open(page, origin, 'missing');
	await expect(page.getByRole('heading', { name: 'We couldn’t find that song' })).toBeVisible();
	await open(page, origin, 'failing');
	await expect(page.getByRole('alert')).toContainText('This song didn’t load');
	await expect(page.getByText('0123456789abcdef')).toBeVisible();
	await expect(page.getByRole('button', { name: 'Try again' })).toBeVisible();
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
		for (const variant of ['available', 'unavailable', 'missing'] as const) {
			await open(page, origin, variant);
			await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
			await settle();
			await page.screenshot({ path: `${shotDir}/track-${variant}-${name}.png`, fullPage: true });
		}
		await context.close();
	});
}
