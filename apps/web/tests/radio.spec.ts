import { expect, test } from '@playwright/test';
import { installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';
import { installPlaylistMocks, PlaylistApi } from './fixtures/playlist-mocks.js';

const open = tracks.filter((track) => track.available);
const own = open.slice(0, 4).map((track) => track.mbid);
const suggestions = open.slice(4, 8);

test.beforeEach(async ({ page }) => {
	await installCatalogueMocks(page);
	await page.route('**/api/library', (route) => route.fulfill({ json: [], headers: { 'x-nntune-session-binding': `${'a'.repeat(42)}A` } }));
});

test('radio starts from a song, and Enhance and Smart Shuffle are offered on a playlist', async ({ page }) => {
	const api = await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p1', name: 'Road trip', track_mbids: [...own] }] }));
	const seeds: string[] = [];
	await page.route('**/v1/radio?*', (route) => {
		seeds.push(new URL(route.request().url()).searchParams.get('seed') ?? '');
		return route.fulfill({ json: { seeds: [], items: suggestions.map(({ art_url: _a, ...row }) => row) } });
	});
	await page.goto('/playlist/p1');
	const list = page.getByRole('list', { name: 'Road trip tracks' });
	await expect(list.getByRole('listitem')).toHaveCount(4);

	await list.getByRole('listitem').first().getByTestId('track-more').click();
	await page.getByRole('menuitem', { name: 'Go to song radio' }).click();
	await expect.poll(() => seeds).toEqual([`track:${own[0]}`]);

	await page.getByRole('button', { name: 'More options', exact: true }).click();
	await expect(page.getByRole('menuitem', { name: 'Smart Shuffle' })).toBeVisible();
	await expect(page.getByRole('menuitem', { name: 'Start playlist radio' })).toBeVisible();
	await page.keyboard.press('Escape');

	await page.getByRole('button', { name: 'Enhance' }).click();
	await expect(page.getByText('Enhanced with 4 songs.')).toBeVisible();
	// A suggestion follows every second song of the playlist.
	const added = suggestions.map((track) => track.mbid);
	await expect.poll(() => api.playlists.get('p1')?.track_mbids).toEqual([own[0], own[1], added[0], own[2], own[3], added[1], added[2], added[3]]);

	await page.getByRole('button', { name: 'Undo' }).click();
	await expect.poll(() => api.playlists.get('p1')?.track_mbids).toEqual(own);
});
