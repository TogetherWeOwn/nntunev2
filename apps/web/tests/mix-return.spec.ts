import { expect, test } from '@playwright/test';
import { installAccountLibrary } from './fixtures/account-library-mock.js';
import { artists, installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';

const artist = artists[0]!;
const followed = tracks[0]!;
const loved = tracks[4]!;

for (const path of ['/made-for-you/release-radar', '/made-for-you', '/home']) {
	for (const pending of [false, true]) {
		test(`${path} drops a ${pending ? 'pending' : 'ready'} mix after a confirmed unfollow`, async ({ page }) => {
			await installCatalogueMocks(page);
			await installAccountLibrary(page, [{
				kind: 'artist', id: artist.mbid, title: artist.name, subtitle: 'Artist', artPath: null, savedAt: 1
			}]);
			await page.route('**/api/library', (route) => route.fulfill({ json: [] }));
			const replies: string[][] = [];
			const gate = Promise.withResolvers<void>();
			await page.route('**/v1/me/mixes*', async (route) => {
				const ids = new URL(route.request().url()).searchParams.get('follow')?.split(',') ?? [];
				const songs = ids.includes(artist.mbid) ? [followed, loved] : [loved];
				replies.push(songs.map((song) => song.title));
				if (pending && replies.length === 1) await gate.promise;
				await route.fulfill({ json: { mixes: [{
					id: 'release-radar', kind: 'release_radar', title: 'Release Radar',
					subtitle: songs.map((song) => song.artist).join(', '), tracks: songs, missing: []
				}] } });
			});
			const main = page.getByRole('main');
			const radar = path.endsWith('release-radar')
				? main.getByRole('list', { name: 'Release Radar tracks' })
				: main.getByRole('article').filter({ hasText: 'Release Radar' });
			const library = main.getByRole('heading', { name: 'Your Library', exact: true });
			const documents: string[] = [];
			page.on('request', (request) => { if (request.isNavigationRequest()) documents.push(request.url()); });
			try {
				await page.goto(path);
				await expect.poll(() => replies).toEqual([[followed.title, loved.title]]);
				if (!pending) await expect(radar).toContainText(followed.artist);
				await page.getByRole('link', { name: 'Your Library overview' }).click();
				await expect(library).toBeVisible();
				await main.getByRole('link', { name: artist.name, exact: true }).click();
				const start = Date.now();
				async function change(method: 'DELETE' | 'PUT') {
					const write = page.waitForResponse((response) =>
						response.url().endsWith('/v1/me/library/artist/' + artist.mbid) && response.request().method() === method);
					const name = method === 'DELETE' ? 'Following' : 'Follow';
					await main.getByRole('button', { name, exact: true }).click();
					expect((await write).ok()).toBe(true);
					await page.goBack();
					await expect(library).toBeVisible();
					await page.goBack();
					await expect(page).toHaveURL(path);
				}
				await change('DELETE');
				if (!pending) await expect(radar).not.toContainText(followed.artist);
				await expect.poll(() => replies.at(-1)).toEqual([loved.title]);
				await expect(radar).toContainText(loved.artist);
				gate.resolve();
				await page.waitForLoadState('networkidle');
				await expect(radar).not.toContainText(followed.artist);
				await expect(radar).toContainText(loved.artist);
				await page.goForward();
				await expect(library).toBeVisible();
				await page.goForward();
				await change('PUT');
				await expect(radar).toContainText(followed.artist);
				await expect(radar).toContainText(loved.artist);
				expect(documents).toHaveLength(1);
				expect(Date.now() - start).toBeLessThan(60_000);
			} finally {
				gate.resolve();
			}
		});
	}
}
