import AxeBuilder from '@axe-core/playwright';
import { expect, test as base, type Page } from '@playwright/test';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { mkdir } from 'node:fs/promises';
import { artists, bareArtist, installCatalogueMocks } from '../fixtures/catalogue-mocks.js';
import { withIsolatedViteFixture } from '../vite-fixture.helpers.js';

const webRoot = decodeURIComponent(new URL('../../', import.meta.url).pathname);
const shotDir = process.env['SHOT_DIR'];
const test = base.extend<object, { origin: string }>({
	origin: [async ({}, use) => {
		await withIsolatedViteFixture({
			configFile: false,
			mode: 'browser-fixtures',
			root: `${webRoot}tests/fixtures/artist-page/`,
			publicDir: `${webRoot}static`,
			resolve: { alias: {
				'#lib': `${webRoot}src/lib`,
				'$app/state': `${webRoot}tests/fixtures/artist-page/state.ts`,
				'$app/env/public': `${webRoot}tests/fixtures/library-public-env.ts`
			} },
			plugins: [svelte({ configFile: false, compilerOptions: { runes: true } })],
			server: { host: '127.0.0.1', port: 0, fs: { allow: [webRoot] } }
		}, use);
	}, { scope: 'worker' }]
});

async function open(page: Page, origin: string, mbid: string) {
	await installCatalogueMocks(page);
	await page.goto(`${origin}?mbid=${mbid}`);
	await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
	await page.evaluate(async () => {
		await document.fonts.ready;
		await Promise.all([...document.images].map((img) => img.decode().catch(() => undefined)));
	});
}

test('an artist with some tracks available plays, follows and filters releases', async ({ page, origin }) => {
	await page.setViewportSize({ width: 1440, height: 900 });
	await open(page, origin, artists[0].mbid);
	await expect(page.getByRole('heading', { level: 1 })).toHaveText('Aurora Signals');
	await expect(page.getByRole('button', { name: 'Play Aurora Signals' })).toBeEnabled();
	await expect(page.getByRole('list', { name: 'Popular tracks' }).getByRole('listitem')).toHaveCount(4);
	await expect(page.getByRole('button', { name: 'See more' })).toHaveCount(0);

	const follow = page.getByRole('button', { name: 'Follow', exact: true });
	await follow.click();
	await expect(page.getByRole('button', { name: 'Following' })).toHaveAttribute('aria-pressed', 'true');

	const shelf = page.getByRole('region', { name: 'Discography' });
	await expect(shelf.getByRole('link')).toHaveCount(2);
	await shelf.getByRole('button', { name: 'Singles and EPs' }).click();
	await expect(shelf.getByRole('link')).toHaveText(['Glass Harbor']);
	await expect(shelf.getByRole('button', { name: 'Request Glass Harbor' })).toHaveCount(0);
	await shelf.getByRole('button', { name: 'Albums' }).click();
	await expect(shelf.getByRole('link')).toHaveText(['Northern Drift']);
	const { violations } = await new AxeBuilder({ page }).analyze();
	expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual([]);
});

test('an artist with nothing playable disables Play and expands Popular', async ({ page, origin }) => {
	await open(page, origin, bareArtist.mbid);
	await expect(page.getByRole('button', { name: 'Play Quiet Harbor' })).toBeDisabled();
	await expect(page.getByText('Nothing to play yet')).toBeVisible();
	const list = page.getByRole('list', { name: 'Popular tracks' });
	await expect(list.getByRole('listitem')).toHaveCount(5);
	await page.getByRole('button', { name: 'See more' }).click();
	await expect(list.getByRole('listitem')).toHaveCount(7);
	await page.getByRole('button', { name: 'Show less' }).click();
	await expect(list.getByRole('listitem')).toHaveCount(5);
});

test('an unknown artist says so and a failure shows its reference', async ({ page, origin }) => {
	await open(page, origin, '10000000-0000-4000-8000-0000000000ff');
	await expect(page.getByRole('heading', { name: 'Artist not found' })).toBeVisible();
	await page.route('**/v1/artists/*', (route) => route.fulfill({ status: 503, headers: { 'x-request-id': '0123456789abcdef' }, json: { code: 'unavailable', message: 'down', retryable: true } }));
	await page.goto(`${origin}?mbid=${artists[1].mbid}`);
	await expect(page.getByRole('alert')).toContainText('Something went wrong.');
	await expect(page.getByText('0123456789abcdef')).toBeVisible();
	await page.unroute('**/v1/artists/*');
	await page.getByRole('button', { name: 'Try again' }).click();
	await expect(page.getByRole('heading', { level: 1 })).toHaveText('Paper Satellites');
});

for (const [name, viewport, touch] of [['desktop', { width: 1440, height: 900 }, false], ['phone', { width: 390, height: 844 }, true]] as const) {
	test(`screenshot ${name}`, async ({ browser, origin }) => {
		test.skip(!shotDir, 'set SHOT_DIR to write screenshots');
		await mkdir(shotDir!, { recursive: true });
		const context = await browser.newContext({ viewport, hasTouch: touch, isMobile: touch, colorScheme: 'dark' });
		const page = await context.newPage();
		for (const [file, mbid] of [['artist-image', artists[0].mbid], ['artist-bare', bareArtist.mbid]] as const) {
			await open(page, origin, mbid);
			await page.screenshot({ path: `${shotDir}/${file}-${name}.png`, fullPage: true });
		}
		await context.close();
	});
}
