import { expect, test, type Page } from '@playwright/test';
import { installAccountLibrary } from './fixtures/account-library-mock.js';
import { albums, artists, installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';

const artist = artists[0]!;
const row = { kind: 'artist', id: artist.mbid, title: artist.name, subtitle: 'Artist', art_path: null, saved_at: 1, pinned_at: null };
const loved = tracks[4]!;

async function discovery(page: Page, path: string) {
	await installCatalogueMocks(page);
	await page.route('**/api/library', (route) => route.fulfill({ json: [] }));
	await page.route('**/v1/artists', (route) => route.fulfill({ json: [artist] }));
	await page.route('**/v1/me/mixes*', (route) => {
		const follows = new URL(route.request().url()).searchParams.get('follow') === artist.mbid;
		const songs = follows ? [tracks[0]!, loved] : [loved];
		return route.fulfill({ json: { mixes: [{
			id: 'release-radar', kind: 'release_radar', title: 'Release Radar',
			subtitle: songs.map((song) => song.artist).join(', '), tracks: songs, missing: []
		}] } });
	});
	await page.route('**/v1/new-releases*', (route) => {
		const follows = new URL(route.request().url()).searchParams.get('artists') === artist.mbid;
		return route.fulfill({ json: { items: follows ? [{ ...albums[0], available: true }] : [] } });
	});
	const main = page.getByRole('main');
	const radar = path.endsWith('release-radar')
		? main.getByRole('list', { name: 'Release Radar tracks' })
		: main.getByRole('article').filter({ hasText: 'Release Radar' });
	return async (following: boolean) => {
		await expect(radar).toContainText(loved.artist);
		if (following) await expect(radar).toContainText(artist.name);
		else await expect(radar).not.toContainText(artist.name);
		if (path === '/home') {
			const quick = main.getByRole('list', { name: 'Quick access' });
			await expect(quick.getByRole('link', { name: artist.name })).toHaveCount(Number(following));
			await expect(main.getByRole('link', { name: albums[0]!.title })).toHaveCount(Number(following));
		}
	};
}

test('Home updates Quick access, releases and recommendations in place', async ({ page }) => {
	const check = await discovery(page, '/home');
	await page.goto('/home');
	await check(false);
	const button = page.getByRole('button', { name: 'Follow ' + artist.name, exact: true });
	for (const on of [true, false]) {
		const write = page.waitForResponse((response) => response.url().endsWith('/v1/me/library/artist/' + artist.mbid));
		await button.click();
		expect((await write).ok()).toBe(true);
		await check(on);
	}
});

for (const path of ['/home', '/made-for-you', '/made-for-you/release-radar']) {
	for (const late of [false, true]) {
		test(`${path} updates when the return read finishes ${late ? 'after' : 'before'} the save`, async ({ page }) => {
			const check = await discovery(page, path);
			let following = true;
			let write = Promise.withResolvers<void>();
			let read = Promise.withResolvers<void>();
			let snapshot = Promise.withResolvers<boolean>();
			await page.route('**/v1/me/library', async (route) => {
				const items = following ? [row] : [];
				snapshot.resolve(following);
				if (late) await read.promise;
				await route.fulfill({ json: { items } });
			});
			const endpoint = '/v1/me/library/artist/' + artist.mbid;
			await page.route('**' + endpoint, async (route) => {
				await write.promise;
				following = route.request().method() === 'PUT';
				await route.fulfill({ json: following ? row : {} });
			});
			read.resolve();
			await page.goto(path);
			await check(true);
			const main = page.getByRole('main');
			const library = main.getByRole('heading', { name: 'Your Library', exact: true });
			await page.getByRole('link', { name: 'Your Library overview' }).click();
			await expect(library).toBeVisible();
			await main.getByRole('link', { name: artist.name, exact: true }).click();
			for (const on of [false, true]) {
				if (on) {
					await page.goForward();
					await expect(library).toBeVisible();
					await page.goForward();
				}
				write = Promise.withResolvers<void>();
				try {
					const started = page.waitForRequest('**' + endpoint);
					const saved = page.waitForResponse('**' + endpoint);
					await main.getByRole('button', { name: on ? 'Follow' : 'Following', exact: true }).click();
					expect((await started).method()).toBe(on ? 'PUT' : 'DELETE');
					await page.goBack();
					await expect(library).toBeVisible();
					snapshot = Promise.withResolvers<boolean>();
					read = Promise.withResolvers<void>();
					const back = page.waitForRequest('**/v1/me/library');
					await page.goBack();
					await expect(page).toHaveURL(path);
					expect(await snapshot.promise).toBe(!on);
					const request = await back;
					if (!late) expect((await request.response())?.ok()).toBe(true);
					write.resolve();
					expect((await saved).ok()).toBe(true);
					read.resolve();
					await page.waitForLoadState('networkidle');
					await check(on);
				} finally {
					write.resolve();
					read.resolve();
				}
			}
		});
	}
}

test('Home can unfollow an existing artist on the first visit', async ({ page }) => {
	const check = await discovery(page, '/home');
	await installAccountLibrary(page, [{
		kind: 'artist', id: artist.mbid, title: artist.name, subtitle: 'Artist', artPath: null, savedAt: 1
	}]);
	await page.goto('/home');
	await check(true);
	const button = page.getByRole('button', { name: 'Follow ' + artist.name, exact: true });
	await expect(button).toHaveAttribute('aria-pressed', 'true');
	const write = page.waitForResponse('**/v1/me/library/artist/' + artist.mbid);
	await button.click();
	expect((await write).request().method()).toBe('DELETE');
	await check(false);
});
