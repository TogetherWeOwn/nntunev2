import AxeBuilder from '@axe-core/playwright';
import { expect, test as base, type Page } from '@playwright/test';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { mkdir } from 'node:fs/promises';
import { albums, installCatalogueMocks } from '../fixtures/catalogue-mocks.js';
import { withIsolatedViteFixture } from '../vite-fixture.helpers.js';

const webRoot = decodeURIComponent(new URL('../../', import.meta.url).pathname);
const shotDir = process.env['SHOT_DIR'];
const test = base.extend<object, { origin: string }>({
	origin: [async ({}, use) => {
		await withIsolatedViteFixture({
			configFile: false,
			mode: 'browser-fixtures',
			root: `${webRoot}tests/fixtures/album/`,
			publicDir: `${webRoot}static`,
			resolve: { alias: { '#lib': `${webRoot}src/lib`, '$app/env/public': `${webRoot}tests/fixtures/library-public-env.ts`,
				'$app/navigation': `${webRoot}tests/fixtures/playlist/navigation.ts`, '$app/state': `${webRoot}tests/fixtures/artist-page/state.ts` } },
			plugins: [svelte({ configFile: false, compilerOptions: { runes: true } })],
			server: { host: '127.0.0.1', port: 0, fs: { allow: [webRoot] } }
		}, use);
	}, { scope: 'worker' }]
});

const [{ image: _image, ...head }] = albums;
const names = ['Northern Drift', 'Glass Harbor', 'Velvet Static', 'Night Train', 'Static Bloom', 'Low Tide', 'Fern Hours', 'Blue Meridian', 'Paper Lanterns', 'Last Light'];
const trackId = (n: number) => `50000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const rows = (available: (n: number) => boolean, discs = 1) => names.map((title, n) => ({
	mbid: trackId(n + 1), title, medium_no: discs > 1 && n >= names.length / 2 ? 2 : 1, track_no: discs > 1 && n >= names.length / 2 ? n - names.length / 2 + 1 : n + 1,
	duration_ms: (170 + n * 23) * 1000, artist: head.artist, artist_mbid: head.artist_mbid, release_mbid: head.release_mbid, available: available(n)
}));
const deluxe = '60000000-0000-4000-8000-000000000001';
const versions = [
	{ release_mbid: head.release_mbid, title: head.title, year: 2019, countries: ['GB', 'US'], track_count: 10, playable_count: 7 },
	{ release_mbid: deluxe, title: `${head.title} (Deluxe Edition)`, year: 2024, countries: ['XW'], track_count: 13, playable_count: 0 }
];
const variants = {
	all: { album: head, tracks: rows(() => true), versions },
	partly: { album: { ...head, title: 'Night Train to Bergen' }, tracks: rows((n) => n % 3 !== 2, 2).map((row, n) => ({ ...row, ...(n === 5 && { other_version: true }) })), versions },
	none: { album: { ...head, title: 'Static Bloom', type: 'Single' }, tracks: rows(() => false), versions: [] }
};

async function open(page: Page, origin: string, variant: keyof typeof variants | number, playing?: string) {
	await installCatalogueMocks(page);
	if (typeof variant === 'string') await page.route(`**/v1/release-groups/${head.mbid}`, (route) => route.fulfill({ json: variants[variant] }));
	else await page.route(`**/v1/release-groups/${head.mbid}`, (route) => route.fulfill({ status: variant, headers: { 'x-request-id': '0123456789abcdef' }, json: { code: 'x', message: 'x', retryable: false } }));
	await page.goto(`${origin}?mbid=${head.mbid}${playing ? `&playing=${playing}` : ''}`);
}

test('an album with some tracks missing plays what is there and requests the rest', async ({ page, origin }) => {
	await open(page, origin, 'partly', trackId(2));
	await expect(page.getByRole('heading', { level: 1, name: 'Night Train to Bergen' })).toBeVisible();
	await expect(page.getByRole('link', { name: head.artist, exact: true }).first()).toHaveAttribute('href', `/artist/${head.artist_mbid}`);
	const list = page.getByRole('list', { name: 'Night Train to Bergen tracks' });
	await expect(list.getByRole('button', { name: 'Play Northern Drift' })).toBeVisible();
	await expect(list.getByRole('listitem').filter({ hasText: /^Disc [12]$/ })).toHaveText(['Disc 1', 'Disc 2']);
	await expect(list.getByRole('listitem').filter({ hasText: 'Fern Hours' }).locator('.number')).toHaveText('2');
	await list.getByRole('listitem').filter({ hasText: 'Northern Drift' }).getByTestId('track-more').click();
	await expect(page.getByRole('menuitem').first()).toHaveText('Play next');
	await expect(page.getByRole('menuitem', { name: 'Add to queue', exact: true })).toBeVisible();
	await page.keyboard.press('Escape');
	await expect(list.getByRole('button', { name: 'Play Fern Hours' })).toBeVisible();
	await expect(list.getByRole('listitem').filter({ hasText: 'Velvet Static' }).getByRole('button', { name: 'Request Velvet Static' })).toBeVisible();
	await expect(list.getByRole('listitem').filter({ hasText: 'Low Tide' }).getByRole('button', { name: 'Request Low Tide on this version' })).toBeVisible();
	await expect(page.getByRole('region', { name: 'Other versions' }).getByRole('link', { name: `${head.title} (Deluxe Edition)` })).toHaveAttribute('href', `/album/${deluxe}`);
	await expect(list.getByRole('listitem').filter({ hasText: 'Glass Harbor' })).toHaveAttribute('aria-current', 'true');
	await page.getByRole('button', { name: 'Pause' }).click();
	expect(await page.evaluate(() => (window as unknown as { __paused?: boolean }).__paused)).toBe(true);
	await page.getByRole('button', { name: 'Search in list' }).click();
	await page.getByRole('searchbox', { name: 'Search in list' }).fill('fern');
	await expect(list.locator('.row')).toHaveCount(1);
	await page.getByRole('searchbox', { name: 'Search in list' }).fill('');
	const more = page.getByRole('region', { name: `More by ${head.artist}` });
	await expect(more.getByRole('link', { name: albums[1]!.title, exact: true })).toHaveAttribute('href', `/album/${albums[1]!.mbid}`);
	await expect(more.getByRole('link', { name: 'Show all' })).toHaveAttribute('href', `/artist/${head.artist_mbid}/discography`);
	const save = page.getByRole('button', { name: 'Save to Your Library' });
	await save.click();
	await expect(save).toHaveAttribute('aria-pressed', 'true');
	await save.click();
	await expect(save).toHaveAttribute('aria-pressed', 'false');
	const { violations } = await new AxeBuilder({ page }).analyze();
	expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual([]);
});

test('an album with nothing available offers a single Request album pill', async ({ page, origin }) => {
	await open(page, origin, 'none');
	await expect(page.getByRole('button', { name: /^Play / })).toHaveCount(0);
	await expect(page.getByRole('button', { name: 'Shuffle' })).toBeDisabled();
	await page.getByRole('button', { name: 'Request Static Bloom', exact: true }).first().click();
	await expect(page.getByRole('status').filter({ hasText: 'Requested' })).toBeVisible();
});

test('sign-in, missing and failed loads say so in our own words', async ({ page, origin }) => {
	// The root of the standalone fixture is not a member page.
	await open(page, origin + '/album', 401);
	await expect(page.getByRole('link', { name: 'Sign in' })).toHaveAttribute('href', '/login?next=' + encodeURIComponent('/album?mbid=' + head.mbid));
	await expect(page.getByText('Albums are for members. Sign in and we will bring you back.')).toBeVisible();
	await open(page, origin, 404);
	await expect(page.getByRole('heading', { name: 'We couldn’t find that album' })).toBeVisible();
	await open(page, origin, 503);
	await expect(page.getByRole('alert')).toContainText('This album didn’t load');
	await expect(page.getByText('0123456789abcdef')).toBeVisible();
	await expect(page.getByRole('button', { name: 'Try again' })).toBeVisible();
});

test('Share opens a dialog with the link, a start-at time, the embed code and a scannable code', async ({ page, origin }) => {
	await open(page, origin, 'all');
	await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
	await page.getByRole('button', { name: 'More options', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Share', exact: true }).click();
	const dialog = page.getByRole('dialog', { name: /^Share / });
	await expect(dialog).toBeVisible();
	await expect(dialog.getByRole('textbox', { name: 'Link' })).toHaveValue(`${new URL(origin).origin}/s/album/${head.mbid}`);
	await expect(dialog.locator('.qr svg')).toBeVisible();
	await dialog.getByText('Embed', { exact: true }).click();
	await expect(dialog.getByRole('textbox', { name: 'Embed code' })).toHaveValue(new RegExp(`<iframe[^>]+/embed/album/${head.mbid}`));
	await page.keyboard.press('Escape');
	await expect(dialog).toBeHidden();

	const row = page.getByRole('list', { name: `${head.title} tracks` }).getByRole('listitem').filter({ hasText: names[0]! });
	await row.getByTestId('track-more').click();
	await page.getByRole('menuitem', { name: 'Share', exact: true }).click();
	await dialog.getByLabel('Start at').check();
	await dialog.getByLabel('Start time').fill('1:30');
	await expect(dialog.getByRole('textbox', { name: 'Link' })).toHaveValue(`${new URL(origin).origin}/s/track/${trackId(1)}?t=90`);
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
		for (const variant of ['all', 'partly', 'none'] as const) {
			await open(page, origin, variant, variant === 'all' ? trackId(3) : undefined);
			await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
			await settle();
			await page.screenshot({ path: `${shotDir}/album-${variant}-${name}.png`, fullPage: true });
		}
		await open(page, origin, 'all');
		await page.getByRole('button', { name: 'More options', exact: true }).click();
		await page.getByRole('menuitem', { name: 'Share', exact: true }).click();
		await expect(page.getByRole('dialog', { name: /^Share / })).toBeVisible();
		await settle();
		await page.screenshot({ path: `${shotDir}/share-dialog-${name}.png` });
		await page.getByRole('dialog', { name: /^Share / }).getByText('Embed', { exact: true }).click();
		await settle();
		await page.screenshot({ path: `${shotDir}/share-dialog-embed-${name}.png` });
		await installCatalogueMocks(page);
		await page.route(`**/v1/release-groups/${head.mbid}`, () => undefined);
		await page.goto(`${origin}?mbid=${head.mbid}`);
		await expect(page.getByRole('status')).toBeAttached();
		await page.screenshot({ path: `${shotDir}/album-loading-${name}.png` });
		await open(page, origin, 404);
		await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
		await page.screenshot({ path: `${shotDir}/album-missing-${name}.png` });
		await context.close();
	});
}
