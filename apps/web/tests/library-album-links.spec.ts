import { expect } from '@playwright/test';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { mockInvitedLibraryPlayback } from './fixtures/invited-library-playback.js';
import { test } from './helpers/private-music-fixture.js';

const id = (n: number) => `73000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const title = 'Echoes';
const north = { artist: 'North', song: 'Northbound', group: id(1), release: id(2), recording: id(3), track: id(4) };
const south = { artist: 'South', song: 'Southbound', group: id(5), release: id(6), recording: id(7), track: id(8) };
const missing = id(9);

test.beforeEach(async ({ page, origin }) => {
	const [{ body: audio }] = privateStagingAudio();
	const albums = [north, south];
	const fixture = await mockInvitedLibraryPlayback(page, origin, {
		libraryItems: () => albums.map(({ track, song }) => ({ id: track, title: song, duration_ms: 14_000 })),
		playableTrackId: (track) => albums.some((album) => album.track === track) ? track : undefined,
		audio
	});
	await fixture.signIn();
	await page.route('**/v1/me/settings', (route) => route.fulfill({ json: { show_unavailable: true } }));
	await page.route('**/v1/artists', (route) => route.fulfill({ json: [] }));
	await page.route('**/v1/releases', (route) => route.fulfill({ json: [
		{ mbid: north.release, release_group_mbid: north.group, title, artist: north.artist, release_type: 'Album' },
		{ mbid: south.release, title, artist: south.artist, release_type: 'Album' },
		{ mbid: missing, title: 'Missing album', artist: 'East', release_type: 'Album' }
	] }));
	await page.route((url) => url.pathname.startsWith('/v1/release-groups/'), (route) => {
		const requested = new URL(route.request().url()).pathname.split('/').at(-1);
		const album = albums.find(({ group, release }) => requested === group || requested === release);
		if (!album) return route.fulfill({ status: 404, json: { error: 'Album not found' } });
		return route.fulfill({ json: {
			album: { mbid: album.group, title, type: 'Album', artist: album.artist, release_mbid: album.release, art_url: null },
			versions: [{ release_mbid: album.release, title, year: 2020, countries: [], track_count: 1, playable_count: 1 }],
			tracks: [{
				mbid: album.recording, title: album.song, artist: album.artist, release_mbid: album.release,
				duration_ms: 14_000, medium_no: 1, track_no: 1, available: true, track_id: album.track
			}]
		} });
	});
});

for (const source of [
	{ name: 'Search', path: '/search' },
	{ name: 'Home', path: '/home' },
	{ name: 'Home’s full album shelf', path: '/home?shelf=albums' }
]) {
	for (const { album, destination } of [{ album: north, destination: north.group }, { album: south, destination: south.release }]) {
		test(`${source.name} opens and plays ${album.artist}’s ${title}`, async ({ page, origin }) => {
			await page.goto(origin + source.path);
			const main = page.getByRole('main');
			const shelf = source.path.includes('?shelf=') ? main : main.getByRole('region', { name: 'Albums in your library' });
			const card = shelf.getByRole('article').filter({ has: page.getByText(album.artist, { exact: true }) });
			await card.getByRole('link', { name: title, exact: true }).click();
			await expect(page).toHaveURL(`${origin}/album/${destination}`);
			await expect(main.getByRole('heading', { level: 1, name: title })).toBeVisible();
			await expect(main.getByText(album.artist, { exact: true }).first()).toBeVisible();
			await main.getByRole('button', { name: `Play ${title}`, exact: true }).click();
			await expect(page.getByTestId('library-now-playing').first()).toContainText(album.song);
			await expect.poll(() => page.evaluate(() => Array.from(document.querySelectorAll('audio'))
				.some((media) => !media.paused && media.currentTime > 0))).toBe(true);
		});
	}
}

test('Home shows an explicit destination if the album lookup fails', async ({ page, origin }) => {
	await page.goto(origin + '/home');
	await page.getByRole('region', { name: 'Albums in your library' }).getByRole('link', { name: 'Missing album' }).click();
	await expect(page).toHaveURL(`${origin}/album/${missing}`);
	await expect(page.getByRole('heading', { name: 'We couldn’t find that album' })).toBeVisible();
});

test('an old title-only album link explains that the album could not be found', async ({ page, origin }) => {
	await page.goto(`${origin}/library?album=${title}`);
	await expect(page.getByRole('heading', { name: 'We couldn’t find that album' })).toBeVisible();
});
