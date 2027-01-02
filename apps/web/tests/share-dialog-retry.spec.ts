import { expect, test } from '@playwright/test';
import { installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';
import { installPlaylistMocks, PlaylistApi } from './fixtures/playlist-mocks.js';

const mbid = '40000000-0000-4000-8000-000000000001';
const song = {
	mbid, title: 'Harbor Song', artist: 'Rope Walk', artist_mbid: null, release_mbid: null, release: null,
	year: 2019, duration_ms: 120_000, art_url: null, available: true
};

test('Share says when it cannot open, and opens on a later press', async ({ page }) => {
	const errors: Error[] = [];
	page.on('pageerror', (error) => errors.push(error));
	await page.route('**/api/library', (route) => route.fulfill({ json: [] }));
	await page.route(`**/v1/tracks/${mbid}`, (route) => route.fulfill({ json: song }));
	await page.goto(`/track/${mbid}`);
	await expect(page.getByRole('heading', { level: 1, name: song.title })).toBeVisible();
	await page.waitForLoadState('networkidle');
	const share = async () => {
		await page.getByRole('main').getByRole('button', { name: 'More options', exact: true }).click();
		await page.getByRole('menuitem', { name: 'Share', exact: true }).click();
	};
	const dialog = page.getByRole('dialog', { name: `Share ${song.title}` });
	const failure = page.getByTestId('toast').filter({ hasText: 'We couldn’t open that. Try again, or reload the page.' });

	// The song page loads the dialog's styles with its own, so the code is what can fail. The message needs its own code.
	const assets = '**/_app/immutable/**';
	await page.route(assets, async (route) => {
		const response = await route.fetch();
		return (await response.text()).includes('Could not open sharing') ? route.abort() : route.fulfill({ response });
	});
	for (let attempt = 0; attempt < 2; attempt++) {
		const failed = page.waitForEvent('requestfailed', { timeout: 5_000 });
		await share();
		await failed;
		await expect(failure).toHaveCount(1);
		await expect(dialog).toHaveCount(0);
	}

	await page.unroute(assets);
	await share();
	await expect(dialog).toBeVisible();
	await expect(failure).toHaveCount(0);
	await dialog.getByRole('button', { name: 'Close', exact: true }).click();
	await expect(dialog).toHaveCount(0);
	await share();
	await expect(dialog).toBeVisible();
	expect(errors).toEqual([]);
});

test('Enhance still offers Undo after the first Share fails offline', async ({ page, context }) => {
	await installCatalogueMocks(page);
	const songs = tracks.filter((track) => track.available);
	const original = songs.slice(0, 2).map((track) => track.mbid);
	const api = await installPlaylistMocks(page, new PlaylistApi({
		playlists: [{ id: 'p1', name: 'Road trip', track_mbids: [...original] }]
	}));
	await page.route('**/v1/radio?*', (route) => route.fulfill({
		json: { seeds: [], items: songs.slice(2, 6).map(({ art_url: _art, ...track }) => track) }
	}));
	await page.goto('/playlist/p1');
	const rows = page.getByRole('list', { name: 'Road trip tracks' }).getByRole('listitem');
	await expect(rows).toHaveCount(2);
	await page.waitForLoadState('networkidle');
	await rows.first().getByTestId('track-more').click();
	await context.setOffline(true);
	const failed = page.waitForEvent('requestfailed', (request) => request.resourceType() === 'script');
	await page.getByRole('menuitem', { name: 'Share', exact: true }).click();
	await failed;
	// Keep the connection down for the failure message's download too.
	await page.waitForTimeout(500);
	await context.setOffline(false);

	await page.getByRole('button', { name: 'Enhance', exact: true }).click();
	const saved = () => api.playlists.get('p1')?.track_mbids;
	await expect.poll(saved).toHaveLength(6);
	await expect(rows).toHaveCount(6);
	const undo = page.getByRole('button', { name: 'Undo', exact: true });
	await expect(undo).toBeVisible();
	await undo.click();
	await expect.poll(saved).toEqual(original);
	await expect(rows).toHaveCount(2);
});
