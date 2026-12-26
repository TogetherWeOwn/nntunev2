import { expect } from '@playwright/test';
import { mockInvitedLibraryPlayback } from './fixtures/invited-library-playback.js';
import { serveRangedAudio, test } from './helpers/private-music-fixture.js';

const SECONDS = 120;
const mbid = '40000000-0000-4000-8000-000000000001';
const song = {
	mbid, track_id: '50000000-0000-4000-8000-000000000001', title: 'Harbor Song', artist: 'Rope Walk', artist_mbid: null,
	release_mbid: null, release: null, year: 2019, duration_ms: SECONDS * 1000, art_url: null, available: true
};
// `/api/library` lists only the 50 newest songs.
const newest = Array.from({ length: 50 }, (_, n) => ({ id: `60000000-0000-4000-8000-${String(n).padStart(12, '0')}`, title: `New Song ${n}`, duration_ms: 60_000 }));

function silentWav() {
	const rate = 8_000, wav = Buffer.alloc(44 + rate * 2 * SECONDS);
	wav.write('RIFF', 0); wav.writeUInt32LE(wav.length - 8, 4); wav.write('WAVEfmt ', 8);
	wav.writeUInt32LE(16, 16); wav.writeUInt16LE(1, 20); wav.writeUInt16LE(1, 22); wav.writeUInt32LE(rate, 24);
	wav.writeUInt32LE(rate * 2, 28); wav.writeUInt16LE(2, 32); wav.writeUInt16LE(16, 34);
	wav.write('data', 36); wav.writeUInt32LE(wav.length - 44, 40);
	return wav;
}

test.use({
	privateMediaMiddleware: async ({}, use) => {
		await use((request, response, next) => {
			if (request.url !== `/v1/share/track/${mbid}`) return next();
			response.setHeader('content-type', 'application/json');
			response.end(JSON.stringify({ kind: 'track', mbid, title: song.title, artist: song.artist, album: null, year: 2019, art_url: '/v1/art/placeholder' }));
		});
	}
});

for (const [name, listed] of [['is not one of the newest songs', newest], ['is one of the newest songs', [{ id: song.track_id, title: song.title, duration_ms: song.duration_ms }, ...newest.slice(1)]]] as const) {
	test(`a song shared at a time opens and plays from there when it ${name}`, async ({ page, origin }) => {
		const audio = silentWav();
		const fixture = await mockInvitedLibraryPlayback(page, origin, {
			libraryItems: () => [...listed], playableTrackId: (id) => (id === song.track_id ? id : undefined),
			durationMsFor: () => song.duration_ms, audio: (route) => serveRangedAudio(route, audio, 'audio/wav')
		});
		await fixture.signIn();
		await page.route(`${origin}/v1/tracks/${mbid}`, (route) => route.fulfill({ json: song }));

		await page.goto(`${origin}/s/track/${mbid}?t=90`);
		await expect(page.getByTestId('library-now-playing')).toContainText(song.title);
		await expect(page.getByText('That link does not match a song here.')).toHaveCount(0);
		await page.getByTestId('player-bar').getByRole('button', { name: 'Play', exact: true }).click();
		const time = () => page.getByTestId('audio-player').evaluate((element: HTMLAudioElement) => element.currentTime);
		await expect.poll(time).toBeGreaterThanOrEqual(90);
		expect(await time()).toBeLessThan(100);
	});
}

const album = { mbid: '70000000-0000-4000-8000-000000000001', title: 'Harbor Album', type: 'Album', artist: song.artist, artist_mbid: null, year: 2019, release_mbid: null, art_url: null };
const playlist = { id: 'harbor', name: 'Harbor Playlist', description: '', is_public: false, folder_id: null, cover_url: null, track_count: 1, updated_at: 1_700_000_000 };

for (const [path, title, timed] of [
	[`/track/${mbid}?t=90`, song.title, true],
	[`/track/${mbid}`, song.title, false],
	[`/album/${album.mbid}`, album.title, false],
	[`/playlist/${playlist.id}`, playlist.name, false]
] as const) {
	for (const recovers of [true, false]) {
		test(`main Play on ${path} ${recovers ? 'retries playback' : 'explains a persistent session failure'}`, async ({ page, origin }) => {
			const audio = silentWav();
			const fixture = await mockInvitedLibraryPlayback(page, origin, {
				libraryItems: () => [], playableTrackId: (id) => id === song.track_id ? id : undefined,
				durationMsFor: () => song.duration_ms, audio: (route) => serveRangedAudio(route, audio, 'audio/wav')
			});
			await fixture.signIn();
			await page.route(`${origin}/v1/tracks/${mbid}`, (route) => route.fulfill({ json: song }));
			await page.route(`${origin}/v1/release-groups/${album.mbid}*`, (route) => route.fulfill({ json: { album, tracks: [song], versions: [] } }));
			await page.route(`${origin}/v1/me/playlists`, (route) => route.fulfill({ json: { folders: [], playlists: [playlist] } }));
			await page.route(`${origin}/v1/me/playlists/${playlist.id}`, (route) => route.fulfill({ json: { ...playlist, track_mbids: [mbid] } }));
			const session = `${origin}/v1/me/likes/session`;
			let unavailable = timed;
			await page.route(session, (route) => unavailable ? route.fulfill({ status: 503 }) : route.fallback());
			await page.goto(origin + path);
			const play = page.getByRole('main').getByRole('button', { name: `Play ${title}`, exact: true }).first();
			await expect(play).toBeVisible();
			if (!timed) {
				await page.getByTestId('track-more').click();
				unavailable = true;
				await page.getByRole('menuitem', { name: 'Add to queue', exact: true }).click();
			}
			await expect(page.getByRole('main').locator('li[aria-current="true"]')).toContainText(song.title);
			unavailable = !recovers;
			await play.click();
			if (!recovers) {
				await expect(page.getByText('We couldn’t verify your playback session. Try Play again.')).toBeVisible();
				return;
			}
			const player = page.getByTestId('audio-player');
			await expect(player).toHaveJSProperty('paused', false);
			const time = () => player.evaluate((element: HTMLAudioElement) => element.currentTime);
			await expect.poll(time).toBeGreaterThanOrEqual(timed ? 90 : 0);
			expect(await time()).toBeLessThan(timed ? 100 : 10);
		});
	}
}
