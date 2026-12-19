import { expect, test, type Locator, type Page } from '@playwright/test';
import { albums, tracks } from './fixtures/catalogue-mocks.js';
import { installHomeMocks } from './fixtures/home-mocks.js';

// A phone has no hover: every missing card must show its Request, and a tap must send that release and nothing else.
test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });

const releases = albums.slice(0, 6).map(({ image: _image, ...album }, n) => ({ ...album, release_date: '2026-12-01', available: n % 2 === 1 }));
const album = albums[1]!;
const versions = [
	{ release_mbid: album.release_mbid, title: album.title, year: 2024, countries: ['GB'], track_count: 2, playable_count: 1 },
	...['Deluxe', 'Live', 'Remastered'].map((edition, n) => ({
		release_mbid: `60000000-0000-4000-8000-${String(n + 1).padStart(12, '0')}`, title: `${album.title} (${edition})`,
		year: 2025, countries: ['XW'], track_count: 4, playable_count: n === 1 ? 4 : 0
	}))
];
const missing = releases.filter((row) => !row.available).map((row) => ({ title: row.title, mbid: row.release_mbid }));
const playable = releases.filter((row) => row.available).map((row) => row.title);
const surfaces = [
	{ name: 'Home', path: '/home', within: (page: Page) => page.getByRole('region', { name: 'New releases' }), missing, playable },
	{ name: 'New releases', path: '/new-releases', within: (page: Page) => page.getByRole('main'), missing, playable },
	{
		name: 'Other versions of an album', path: `/album/${album.mbid}`, within: (page: Page) => page.getByRole('region', { name: 'Other versions' }),
		missing: [versions[1]!, versions[3]!].map((row) => ({ title: row.title, mbid: row.release_mbid })), playable: [versions[2]!.title]
	}
];

async function open(page: Page, path: string, showMissing = true) {
	await installHomeMocks(page);
	const sent: unknown[] = [];
	const plays: string[] = [];
	await page.route('**/v1/plays', (route) => { plays.push(route.request().url()); return route.fulfill({ status: 503, json: {} }); });
	await page.route('**/v1/me/settings', (route) => route.fulfill({ json: { show_unavailable: showMissing } }));
	await page.route('**/v1/new-releases*', (route) => route.fulfill({ json: { items: releases, next_cursor: null } }));
	await page.route(`**/v1/release-groups/${album.mbid}*`, (route) => {
		const { image: _image, ...shown } = album;
		return route.fulfill({ json: { album: shown, tracks: tracks.filter((row) => row.release_mbid === album.release_mbid), versions } });
	});
	await page.route('**/v1/track-requests', async (route) => {
		const body = route.request().postDataJSON() as object;
		sent.push(body);
		await new Promise((done) => setTimeout(done, 300));
		return route.fulfill({ status: 201, json: { id: 'req1', outcome: 'created', release_mbid: null, title: 'x', artist_name: null, ...body } });
	});
	await page.goto(path);
	return { sent, plays };
}

const seen = (control: Locator) => control.evaluate((el) => el.checkVisibility({ opacityProperty: true, visibilityProperty: true }));

for (const surface of surfaces) {
	test(`${surface.name}: every missing card shows Request, and one tap requests that release in place`, async ({ page }) => {
		const { sent, plays } = await open(page, surface.path);
		const shelf = surface.within(page);
		const ask = (title: string) => shelf.getByRole('button', { name: `Request ${title}`, exact: true });
		for (const row of surface.missing) {
			await expect(ask(row.title)).toBeVisible();
			expect(await seen(ask(row.title)), row.title).toBe(true);
		}
		await expect(shelf.getByRole('button', { name: /^Request / })).toHaveCount(surface.missing.length);
		for (const title of surface.playable) await expect(shelf.getByRole('link', { name: title, exact: true })).toBeVisible();

		const wanted = surface.missing[1]!;
		const at = page.url();
		await ask(wanted.title).scrollIntoViewIfNeeded();
		const box = (await ask(wanted.title).boundingBox())!;
		const [x, y] = [box.x + box.width / 2, box.y + box.height / 2];
		await page.touchscreen.tap(x, y);
		await page.touchscreen.tap(x, y);
		const status = shelf.getByRole('status').filter({ hasText: `Requested: ${wanted.title}` });
		await expect(status).toBeVisible();
		expect(await seen(status)).toBe(true);
		await page.touchscreen.tap(x, y);
		expect(sent).toEqual([{ kind: 'release', mbid: wanted.mbid }]);
		expect(plays).toEqual([]);
		expect(page.url()).toBe(at);
		await expect(ask(surface.missing[0]!.title)).toBeVisible();
	});
}

test('a missing card still opens its album, and a playable one opens without a Play button on touch', async ({ page }) => {
	const { sent } = await open(page, '/new-releases');
	const main = page.getByRole('main');
	await expect(main.getByRole('button', { name: `Request ${missing[0]!.title}`, exact: true })).toBeVisible();
	await expect(main.getByRole('button', { name: /^Play / })).toHaveCount(0);
	for (const row of releases.slice(0, 2)) {
		await page.goto('/new-releases');
		const cover = main.getByRole('article').filter({ hasText: row.title }).getByRole('img');
		await cover.scrollIntoViewIfNeeded();
		const box = (await cover.boundingBox())!;
		await page.touchscreen.tap(box.x + box.width / 2, box.y + box.height / 2);
		await expect(page).toHaveURL(`/album/${row.mbid}`);
	}
	expect(sent).toEqual([]);
});

test('with missing music hidden, an album’s other versions offer no Request', async ({ page }) => {
	await open(page, `/album/${album.mbid}`, false);
	await expect(page.getByRole('region', { name: 'Other versions' }).getByRole('link', { name: versions[2]!.title })).toBeVisible();
	await expect(page.getByRole('main').getByRole('button', { name: /^Request / })).toHaveCount(0);
});
