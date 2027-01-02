import AxeBuilder from '@axe-core/playwright';
import { expect, test as base, type Page } from '@playwright/test';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { mkdir } from 'node:fs/promises';
import { refusals } from '../fixtures/api-refusals.js';
import { albums, artists, bareArtist, installCatalogueMocks, tracks } from '../fixtures/catalogue-mocks.js';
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
				'$app/navigation': `${webRoot}tests/fixtures/artist-page/navigation.ts`,
				'$app/env/public': `${webRoot}tests/fixtures/library-public-env.ts`
			} },
			plugins: [svelte({ configFile: false, compilerOptions: { runes: true } })],
			server: { host: '127.0.0.1', port: 0, fs: { allow: [webRoot] } }
		}, use);
	}, { scope: 'worker' }]
});

async function open(page: Page, origin: string, mbid: string, discography = false) {
	await installCatalogueMocks(page);
	await page.goto(`${origin}?mbid=${mbid}${discography ? '&discography' : ''}`);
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
	const list = page.getByRole('list', { name: 'Popular tracks' });
	await expect(list.getByRole('listitem')).toHaveCount(4);
	await expect(page.getByRole('button', { name: 'See more' })).toHaveCount(0);
	await expect(page.getByText('1,284,903 monthly listeners')).toBeVisible();
	await expect(list.getByText('48,210 plays')).toBeVisible();
	await expect(list.getByText('1,234,567 plays')).toBeVisible();

	const follow = page.getByRole('button', { name: 'Follow', exact: true });
	await follow.click();
	await expect(page.getByRole('button', { name: 'Following' })).toHaveAttribute('aria-pressed', 'true');

	await expect(list.getByRole('button', { name: 'Request Glass Harbor', exact: true })).toBeVisible();
	await expect(list.getByRole('button', { name: 'Play Glass Harbor', exact: true })).toHaveCount(0);
	await expect(page.getByRole('heading', { name: 'About' })).toBeVisible();
	await expect(page.getByRole('link', { name: 'Wikidata' })).toBeVisible();
	for (const name of ['Artist pick', 'Fans also like', 'Appears on']) await expect(page.getByRole('heading', { name })).toBeVisible();

	const shelf = page.getByRole('region', { name: 'Discography' });
	await expect(shelf.getByRole('link', { name: 'Show all Discography' })).toHaveAttribute('href', `/artist/${artists[0].mbid}/discography`);
	const releases = shelf.getByRole('link').filter({ hasNotText: 'Show all' });
	await expect(releases).toHaveCount(2);
	await shelf.getByRole('button', { name: 'Singles and EPs' }).click();
	await expect(releases).toHaveText(['Glass Harbor']);
	await expect(shelf.getByRole('button', { name: 'Request Glass Harbor' })).toHaveCount(0);
	await shelf.getByRole('button', { name: 'Albums' }).click();
	await expect(releases).toHaveText(['Northern Drift']);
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

for (const discography of [false, true]) {
	test(`a refused member learns why ${discography ? 'the discography' : 'the artist'} is closed and what to do`, async ({ page, origin }) => {
		const answer = (name: keyof typeof refusals) => page.route('**/v1/artists/*', (route) =>
			route.fulfill({ status: refusals[name].status, json: refusals[name].body }));
		await installCatalogueMocks(page);
		await answer('private-listening');
		await page.goto(`${origin}?mbid=${artists[0].mbid}${discography ? '&discography' : ''}`);
		await expect(page.getByRole('heading', { level: 1 })).toHaveText('You can’t open this artist right now');
		await expect(page.getByText('this account doesn’t have access')).toBeVisible();
		await expect(page.getByRole('link', { name: 'support@nntune.com' })).toHaveAttribute('href', 'mailto:support@nntune.com');
		await expect(page.getByText(/something went wrong|subscription|billing/i)).toHaveCount(0);
		const { violations } = await new AxeBuilder({ page }).analyze();
		expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual([]);

		await page.unroute('**/v1/artists/*');
		await answer('lapsed');
		await page.getByRole('button', { name: 'Try again' }).click();
		await expect(page.getByRole('heading', { level: 1 })).toHaveText('Your subscription has lapsed');
		await expect(page.getByRole('link', { name: 'Manage billing' })).toHaveAttribute('href', '/account/billing');

		await page.unroute('**/v1/artists/*');
		await page.reload();
		await expect(page.getByRole('heading', { level: 1 })).toHaveText('Aurora Signals');
	});
}

test('discography shows songs, sorts and filters the grid and shares artist states', async ({ page, origin }) => {
	await page.setViewportSize({ width: 1440, height: 900 });
	await open(page, origin, artists[0].mbid, true);
	await expect(page.getByRole('heading', { level: 1 })).toHaveText('Aurora Signals');
	await expect(page.getByRole('heading', { level: 1 }).getByRole('link')).toHaveAttribute('href', `/artist/${artists[0].mbid}`);
	await expect(page.getByRole('list', { name: 'Northern Drift tracks' }).getByRole('listitem')).toHaveCount(2);
	const sort = page.getByRole('button', { name: 'Sort and view' });
	await sort.click();
	await page.getByRole('menuitemcheckbox', { name: 'Grid' }).click();
	const releases = page.getByRole('region', { name: 'Releases' }).getByRole('link');
	await expect(releases).toHaveText(['Northern Drift', 'Glass Harbor']);
	await sort.click();
	await page.getByRole('menuitemcheckbox', { name: 'Title' }).click();
	await expect(releases).toHaveText(['Glass Harbor', 'Northern Drift']);
	await page.getByRole('button', { name: 'Release type: All' }).click();
	await page.getByRole('menuitemcheckbox', { name: 'Singles and EPs' }).click();
	await expect(releases).toHaveText(['Glass Harbor']);
	await sort.click();
	await page.getByRole('menuitemcheckbox', { name: 'List' }).click();
	await expect(page.getByRole('list', { name: 'Glass Harbor tracks' })).toBeVisible();
	await expect(page.getByRole('heading', { level: 2 })).toHaveText(['Glass Harbor']);
	const { violations } = await new AxeBuilder({ page }).analyze();
	expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual([]);

	await open(page, origin, '10000000-0000-4000-8000-0000000000ff', true);
	await expect(page.getByRole('heading', { name: 'Artist not found' })).toBeVisible();
});

test('keyboard browsing reaches a later edition and requests its missing song on that release', async ({ page, origin }) => {
	await page.setViewportSize({ width: 1100, height: 300 });
	await installCatalogueMocks(page);
	const artist = artists[0];
	const deluxe = { ...albums[0], title: 'Northern Drift Deluxe', release_mbid: albums[2].release_mbid };
	const versions = [albums[0], deluxe].map(album => ({ ...album, track_count: 1, playable_count: 0 }));
	await page.route(`**/v1/artists/${artist.mbid}`, route => route.fulfill({ json: {
		artist, albums: [...albums.slice(0, 2).map(album => ({ ...album, original: true })), deluxe], top_tracks: []
	} }));
	await page.route(`**/v1/release-groups/${deluxe.release_mbid}`, route => route.fulfill({ json: {
		album: deluxe, versions, tracks: [{ ...tracks[0], available: false, release_mbid: deluxe.release_mbid }]
	} }));
	await page.goto(`${origin}?mbid=${artist.mbid}&discography`);
	// The group can resolve to the deluxe when it has more playable tracks.
	await expect(page.getByRole('heading', { name: albums[0].title, exact: true }).getByRole('link')).toHaveAttribute('href', `/album/${albums[0].release_mbid}`);
	await expect(page.getByRole('heading', { name: albums[1].title, exact: true }).getByRole('link')).toHaveAttribute('href', `/album/${albums[1].mbid}`);
	const more = page.getByRole('button', { name: 'More releases' });
	await more.focus();
	await page.keyboard.press('Enter');
	await expect(page.getByRole('link', { name: deluxe.title })).toBeFocused();
	const request = page.waitForRequest(req => req.method() === 'POST' && req.url().endsWith('/track-requests'));
	await page.getByRole('button', { name: 'Request Northern Drift on this version' }).click();
	expect((await request).postDataJSON()).toEqual({ kind: 'release', mbid: deluxe.release_mbid });
});

for (const show of [true, false]) {
	test(`the discography ${show ? 'offers Request for' : 'hides'} songs we don’t have when missing music is ${show ? 'shown' : 'hidden'}`, async ({ page, origin }) => {
		await installCatalogueMocks(page);
		const [held, missing] = albums;
		const asked: string[] = [];
		await page.route('**/v1/me/settings', route => route.fulfill({ json: { show_unavailable: show } }));
		await page.route('**/v1/release-groups/**', route => {
			const { pathname, searchParams } = new URL(route.request().url());
			if (pathname.endsWith('/art')) return route.fallback();
			const playableOnly = searchParams.get('playable') === '1';
			asked.push(playableOnly ? 'playable' : 'all');
			const album = [held.mbid, held.release_mbid].some(id => pathname.endsWith(id)) ? held : missing;
			const rows = tracks.filter(row => row.release_mbid === album.release_mbid).map((row, i) => ({ ...row, available: album === held && i === 0 }));
			return route.fulfill({ json: { album, versions: [], tracks: rows.filter(row => row.available || !playableOnly) } });
		});
		await page.goto(`${origin}?mbid=${artists[0].mbid}&discography`);
		const songs = page.getByRole('list', { name: `${held.title} tracks` }).getByRole('listitem');
		await expect(songs).toHaveCount(show ? 2 : 1);
		await expect(page.getByText('No songs to show with your current settings.')).toHaveCount(show ? 0 : 1);
		await expect(page.getByRole('button', { name: /^Request / })).toHaveCount(show ? 3 : 0);
		expect(new Set(asked)).toEqual(new Set([show ? 'all' : 'playable']));
	});
}

const devices = [
	['desktop', { width: 1440, height: 900 }, 1, false], ['foldable', { width: 945, height: 900 }, 2, false], ['phone', { width: 390, height: 844 }, 2, true]
] as const;

for (const [name, viewport, deviceScaleFactor, touch] of devices) {
	test(`screenshot ${name}`, async ({ browser, origin }) => {
		test.skip(!shotDir, 'set SHOT_DIR to write screenshots');
		await mkdir(shotDir!, { recursive: true });
		const context = await browser.newContext({ viewport, deviceScaleFactor, hasTouch: touch, isMobile: touch, colorScheme: 'dark' });
		const page = await context.newPage();
		for (const [file, mbid, discography] of [['artist-image', artists[0].mbid, false], ['artist-bare', bareArtist.mbid, false], ['discography', artists[0].mbid, true]] as const) {
			await open(page, origin, mbid, discography);
			await page.screenshot({ path: `${shotDir}/after-${file}-${name}.png`, fullPage: true });
		}
		await context.close();
	});
}
