import { expect } from '@playwright/test';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { mockInvitedLibraryPlayback } from './fixtures/invited-library-playback.js';
import { test } from './helpers/private-music-fixture.js';

const id = (n: number) => `73000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const title = 'Echoes';
const north = { artist: 'North', song: 'Northbound', group: id(1), release: id(2), recording: id(3), track: id(4) };
const south = { artist: 'South', song: 'Southbound', release: id(6), recording: id(7), track: id(8) };
const missing = id(9);
const southSecond = { ...south, song: 'Southbound Again', recording: id(10), track: id(11) };
const notFound = { status: 404, json: { code: 'not_found', message: 'not found', retryable: false } };
const release = (album: typeof south, releaseGroup: string | null) => ({
	mbid: album.release, release_group_mbid: releaseGroup, title, artist: album.artist, release_type: 'Album', year: 2020
});
const tracks = (album: typeof south) => [{
	mbid: album.recording, title: album.song, artist: album.artist, release_mbid: album.release,
	duration_ms: 14_000, medium_no: 1, track_no: 1, available: true, track_id: album.track
}];

test.beforeEach(async ({ page, origin }) => {
	const [{ body: audio }] = privateStagingAudio();
	const songs = [north, south, southSecond];
	const fixture = await mockInvitedLibraryPlayback(page, origin, {
		libraryItems: () => songs.map(({ track, song }) => ({ id: track, title: song, duration_ms: 14_000 })),
		playableTrackId: (track) => songs.some((album) => album.track === track) ? track : undefined,
		audio
	});
	await fixture.signIn();
	await page.route('**/v1/me/settings', (route) => route.fulfill({ json: { show_unavailable: true } }));
	await page.route('**/v1/artists', (route) => route.fulfill({ json: [] }));
	await page.route('**/v1/releases', (route) => route.fulfill({ json: [
		release(north, north.group),
		release(south, null),
		{ mbid: missing, release_group_mbid: null, title: 'Missing album', artist: 'East', release_type: 'Album' }
	] }));
	await page.route((url) => /^\/v1\/releases\/[^/]+$/.test(url.pathname), (route) =>
		route.fulfill(new URL(route.request().url()).pathname === `/v1/releases/${south.release}`
			? { json: { release: release(south, null), tracks: [...tracks(south), { ...tracks(southSecond)[0], track_no: 2 }] } }
			: notFound));
	await page.route((url) => url.pathname.startsWith('/v1/release-groups/'), (route) => {
		const requested = new URL(route.request().url()).pathname.split('/').at(-1);
		if (requested !== north.group && requested !== north.release) return route.fulfill(notFound);
		return route.fulfill({ json: {
			album: { mbid: north.group, title, type: 'Album', artist: north.artist, release_mbid: north.release, art_url: null },
			versions: [{ release_mbid: north.release, title, year: 2020, countries: [], track_count: 1, playable_count: 1 }],
			tracks: tracks(north)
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
			await expect(main.getByText(album.song, { exact: true })).toBeVisible();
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

test('Library restores its filter and layout and respects explicit links', async ({ page, origin }) => {
	await page.goto(origin + '/library');
	const main = page.getByRole('main');
	const artists = main.getByRole('button', { name: 'Artists', exact: true });
	const albums = main.getByRole('button', { name: 'Albums', exact: true });
	const list = main.getByRole('button', { name: 'List', exact: true });
	const grid = main.getByRole('button', { name: 'Grid', exact: true });
	const overview = page.getByRole('link', { name: 'Your Library overview' });

	await artists.click();
	await list.click();
	await overview.click();
	await expect(artists).toHaveAttribute('aria-pressed', 'true');
	await expect(list).toHaveAttribute('aria-pressed', 'true');
	await page.reload();
	await expect(artists).toHaveAttribute('aria-pressed', 'true');
	await expect(list).toHaveAttribute('aria-pressed', 'true');

	await page.goto(origin + '/library?view=albums');
	await expect(albums).toHaveAttribute('aria-pressed', 'true');
	await expect(list).toHaveAttribute('aria-pressed', 'true');
	await overview.click();
	await expect(page).toHaveURL(origin + '/library');
	await expect(artists).toHaveAttribute('aria-pressed', 'true');

	await page.goto(origin + '/library?view=grid&filter=album');
	await expect(albums).toHaveAttribute('aria-pressed', 'true');
	await expect(grid).toHaveAttribute('aria-pressed', 'true');
	await artists.click();
	await expect(artists).toHaveAttribute('aria-pressed', 'true');
	await list.click();
	await expect(list).toHaveAttribute('aria-pressed', 'true');
	await page.reload();
	await expect(artists).toHaveAttribute('aria-pressed', 'true');
	await expect(list).toHaveAttribute('aria-pressed', 'true');

	await page.goto(origin + '/library?view=tracks');
	await expect(page).toHaveURL(origin + '/library/tracks?view=tracks');
	await expect(page.getByTestId('library-list')).toBeVisible();
});

test('album Play starts at track one when track one is already queued', async ({ page, origin }) => {
	await page.goto(origin + '/album/' + north.group);
	const main = page.getByRole('main');
	const nowPlaying = page.getByTestId('library-now-playing').first();
	await main.getByRole('button', { name: `Play ${title}`, exact: true }).click();
	await expect(nowPlaying).toContainText(north.song);

	await page.getByRole('link', { name: 'Browse', exact: true }).click();
	const southCard = main.getByRole('region', { name: 'Albums in your library' }).getByRole('article')
		.filter({ has: page.getByText(south.artist, { exact: true }) });
	await southCard.getByRole('link', { name: title, exact: true }).click();
	await expect(main.getByText(southSecond.song, { exact: true })).toBeVisible();
	await main.getByRole('button', { name: `More options for ${south.song}`, exact: true }).click();
	await page.getByRole('menuitem', { name: 'Add to queue', exact: true }).click();
	await expect(page.getByTestId('player-announcement')).toHaveText(`Added ${south.song} to the queue.`);
	await expect(nowPlaying).toContainText(north.song);

	await main.getByRole('button', { name: `Play ${title}`, exact: true }).click();
	await expect(nowPlaying).toContainText(south.song);
	await expect.poll(() => page.evaluate(() => Array.from(document.querySelectorAll('audio'))
		.some((media) => !media.paused && media.currentTime > 0))).toBe(true);
});
