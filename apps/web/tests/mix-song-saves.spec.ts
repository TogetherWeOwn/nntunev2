import { expect, test, type Page } from '@playwright/test';
import { installAccountLibrary } from './fixtures/account-library-mock.js';
import { artists, tracks } from './fixtures/catalogue-mocks.js';
import { installHomeMocks } from './fixtures/home-mocks.js';
import { installPlaylistMocks, PlaylistApi } from './fixtures/playlist-mocks.js';

const songs = tracks.filter((track) => track.available).slice(0, 8).map((song) => ({
	...song, track_id: '5' + song.mbid.slice(1)
}));
const missing = tracks.find((track) => !track.available)!;
const mix = { id: 'daily-1', kind: 'daily', title: 'Daily Mix 1', subtitle: 'Aurora Signals', tracks: songs, missing: [missing] };

test('Home shows a mix from a followed artist when the library arrives after mount', async ({ page }) => {
	await installHomeMocks(page, { saved: false });
	const artist = artists[0]!;
	await installAccountLibrary(page, [{
		kind: 'artist', id: artist.mbid, title: artist.name, subtitle: 'Artist', artPath: null, savedAt: 1
	}]);
	await page.route((url) => url.pathname === '/v1/me/mixes', (route) => {
		const followed = new URL(route.request().url()).searchParams.get('follow') === artist.mbid;
		return route.fulfill({ json: { mixes: followed ? [mix] : [] } });
	});
	await page.goto('/home');
	await expect(page.getByRole('region', { name: 'Made for you' }).getByRole('link', { name: mix.title })).toBeVisible();
});

async function openMix(page: Page) {
	const playlists = new PlaylistApi();
	const writes: unknown[] = [];
	await installHomeMocks(page);
	await installPlaylistMocks(page, playlists);
	await page.route((url) => url.pathname === '/v1/me/mixes', (route) => route.fulfill({ json: { generated_for: '2026-12-09', week: '2026-W50', reason: null, mixes: [mix] } }));
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: { items: [], session_binding: `${'a'.repeat(42)}A` } }));
	await page.route('**/v1/me/likes/track/*', (route) => {
		const target = new URL(route.request().url()).pathname.split('/').pop()!;
		writes.push({ method: route.request().method(), target, body: route.request().postDataJSON() });
		return route.fulfill({ json: { target_id: target, liked_at: 1 } });
	});
	await page.goto('/made-for-you/daily-1');
	return { playlists, writes };
}

test('a mix saves one song by itself from the keyboard, and a missing song offers only Request', async ({ page }) => {
	const { playlists, writes } = await openMix(page);
	const list = page.getByRole('list', { name: 'Daily Mix 1 tracks' });
	const heart = list.getByRole('button', { name: `Like ${songs[1]!.title}`, exact: true });
	await expect(heart).toHaveAttribute('aria-pressed', 'false');
	await heart.focus();
	await page.keyboard.press('Space');
	await expect(heart).toHaveAttribute('aria-pressed', 'true');
	await expect(list.getByRole('button', { name: /^Like /, pressed: true })).toHaveCount(1);
	expect(writes).toEqual([{ method: 'PUT', target: songs[1]!.mbid, body: { track_id: songs[1]!.track_id } }]);
	expect(playlists.playlists.size).toBe(0);

	const unavailable = page.getByRole('region', { name: 'Not on NNTune yet' });
	await expect(unavailable.getByRole('button', { name: `Request ${missing.title}` })).toBeVisible();
	await expect(unavailable.getByRole('button', { name: /^Like / })).toHaveCount(0);
});

test.describe('on a phone', () => {
	test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });

	test('a mix saves one song through its row menu, and a missing song’s menu offers no save', async ({ page }) => {
		const { playlists, writes } = await openMix(page);
		const song = songs[1]!;
		const save = page.getByRole('menuitem', { name: 'Save to Liked Songs', exact: true });
		const remove = page.getByRole('menuitem', { name: 'Remove from Liked Songs', exact: true });
		const more = page.getByRole('button', { name: `More options for ${song.title}`, exact: true });
		await expect(page.getByRole('button', { name: `Like ${song.title}`, exact: true })).toBeHidden();

		await more.tap();
		await save.tap();
		await expect.poll(() => writes).toEqual([{ method: 'PUT', target: song.mbid, body: { track_id: song.track_id } }]);
		await more.tap();
		await expect(remove).toBeVisible();
		await expect(save).toHaveCount(0);
		expect(playlists.playlists.size).toBe(0);
		await page.keyboard.press('Escape');

		await page.getByRole('button', { name: `More options for ${missing.title}`, exact: true }).tap();
		await expect(page.getByRole('menu', { name: `Actions for ${missing.title}` })).toBeVisible();
		await expect(save).toHaveCount(0);
	});
});
