import { expect, type Page } from '@playwright/test';
import { albums, installCatalogueMocks } from './fixtures/catalogue-mocks.js';
import { mockInvitedLibraryPlayback } from './fixtures/invited-library-playback.js';
import { openQueue } from './helpers/library-page.js';
import { serveRangedAudio, test } from './helpers/private-music-fixture.js';

const SECONDS = 12;
const mbid = (kind: number, n: number) => `${kind}0000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const album = albums[0]!;
const playable = (n: number) => mbid(5, n);
const PLAYING = playable(1), VISIBLE = playable(5);
const albumSongs = [[2, 'Unmatched Song', 1], [3, 'Unnamed Artist', 2], [4, 'Guest Song', 3]].map(([n, title, artist]) => ({
	mbid: mbid(4, n as number), track_id: playable(n as number), title: `Album ${title}`, artist: `Artist ${artist}`, artist_mbid: mbid(1, 60 + (artist as number)),
	artists: [{ mbid: mbid(1, 60 + (artist as number)), name: `Artist ${artist}`, join_phrase: '' }], artist_credit: `Artist ${artist}`,
	release_mbid: album.release_mbid, release: album.title, duration_ms: SECONDS * 1000, medium_no: 1, track_no: n, available: true
}));
/** What the Library knows of the album's songs: no recording, then no artist, then only the album's artist. */
const librarySongs = [
	{ recording_mbids: [], artist: 'Artist 1', artist_mbid: mbid(1, 61) },
	{ recording_mbids: [mbid(4, 3)], artist: null, artist_mbid: null },
	{ recording_mbids: [mbid(4, 4)], artist: 'Artist 9', artist_mbid: mbid(1, 69) }
].map((known, n) => ({ id: playable(n + 2), title: `Library Song ${n + 2}`, duration_ms: SECONDS * 1000, ...known }));
const other = (id: string, title: string) => ({ id, recording_mbids: [id], title, artist: 'Someone', artist_mbid: mbid(1, 70), duration_ms: SECONDS * 1000 });

function silence() {
	const rate = 8000, body = Buffer.alloc(44 + rate * 2 * SECONDS);
	body.write('RIFF', 0); body.writeUInt32LE(body.length - 8, 4); body.write('WAVEfmt ', 8); body.writeUInt32LE(16, 16);
	body.writeUInt16LE(1, 20); body.writeUInt16LE(1, 22); body.writeUInt32LE(rate, 24); body.writeUInt32LE(rate * 2, 28);
	body.writeUInt16LE(2, 32); body.writeUInt16LE(16, 34); body.write('data', 36); body.writeUInt32LE(body.length - 44, 40);
	return body;
}

const current = (page: Page) => page.locator('[data-testid="queue-item"][aria-current="true"]');

test('songs queued from the Library are skipped once the member hides them from their album', async ({ page, origin }) => {
	await page.setViewportSize({ width: 1280, height: 800 });
	await installCatalogueMocks(page);
	const audio = silence();
	const fixture = await mockInvitedLibraryPlayback(page, origin, {
		libraryItems: () => [other(PLAYING, 'Playing Song'), ...librarySongs, other(VISIBLE, 'Visible Song')] as never,
		playableTrackId: (id) => id, durationMsFor: () => SECONDS * 1000, audio: (route) => serveRangedAudio(route, audio, 'audio/wav')
	});
	await fixture.signIn();
	await page.route(`${origin}/v1/release-groups/${album.mbid}`, (route) => route.fulfill({ json: { album, tracks: albumSongs } }));
	await page.route((url) => url.pathname.startsWith('/v1/me/hidden'), (route) =>
		route.fulfill({ json: route.request().method() === 'GET' ? { tracks: [], artists: [] } : { hidden: true } }));
	const asked: string[] = [];
	page.on('request', (request) => { if (request.method() === 'POST' && new URL(request.url()).pathname === '/v1/plays') asked.push(request.postDataJSON().track_id); });

	await page.goto(`${origin}/library/tracks`);
	await page.getByTestId('library-item').first().dblclick();
	await openQueue(page);
	await expect(current(page)).toHaveAttribute('data-track-id', PLAYING);
	await page.getByRole('main').evaluate((main, href) => main.append(Object.assign(document.createElement('a'), { href, textContent: 'Go to album' })), `/album/${album.mbid}`);
	await page.getByRole('link', { name: 'Go to album', exact: true }).click();
	for (const [song, label] of [[0, 'Hide this song'], [1, 'Don’t play this artist'], [2, 'Don’t play this artist']] as const) {
		await page.getByRole('main').getByRole('button', { name: `More options for ${albumSongs[song]!.title}`, exact: true }).click();
		await page.getByRole('menuitem', { name: label, exact: true }).click();
	}
	await expect(page.getByTestId('queue-item')).toHaveCount(5);
	await expect(current(page)).toHaveAttribute('data-track-id', PLAYING);

	await expect(current(page)).not.toHaveAttribute('data-track-id', PLAYING, { timeout: 20_000 });
	await expect(current(page)).toHaveAttribute('data-track-id', VISIBLE);
	expect(asked).toEqual([PLAYING, VISIBLE]);
});
