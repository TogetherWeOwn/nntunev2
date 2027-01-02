import { expect, test, type Locator, type Page } from '@playwright/test';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { albums, artists, installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';
import { nextButton, openQueue, pageAction, queueSong, setRepeat, visitNewSongs } from './helpers/library-page.js';
import { pinEndOfTrackAdvance, queuedPlayName, serveFlac, test as armed } from './helpers/private-music-fixture.js';

const armedTest = armed.extend({ baseURL: async ({ origin }, use) => use(origin) });
const tone = privateStagingAudio().find(({ file }) => file === 'tone-a.flac')!;
test.use({ viewport: { width: 1280, height: 800 } });
armedTest.use({ viewport: { width: 1280, height: 800 } });

const song = tracks[0]!;
const album = albums[0]!;
const RECORDING = song.mbid;
const ARTIST = artists[0]!.mbid;
const PLAY_ID = '50000000-0000-4000-8000-000000000001';
const SESSION_BINDING = 'A'.repeat(43);

const lib = {
	cur: { id: 'cur-1', title: 'Opening Track', artist: 'Opener', streamUrl: '/test-audio/cur-1' },
	stale: { id: PLAY_ID, title: 'Library Copy', artist: 'Lead & Guest', streamUrl: '/test-audio/stale' },
	vis: { id: 'vis-1', title: 'Visible Next', artist: 'Open Band', streamUrl: '/test-audio/vis-1' }
};

type HiddenFixture = {
	tracks: { id: string; title: string; artist: string }[];
	artists: { id: string; name: string }[];
};

const none = (): HiddenFixture => ({ tracks: [], artists: [] });
const byRecording = (): HiddenFixture => ({ tracks: [{ id: RECORDING, title: song.title, artist: song.artist }], artists: [] });
const byArtist = (): HiddenFixture => ({ tracks: [], artists: [{ id: ARTIST, name: song.artist }] });

async function openLibrary(page: Page, items: object[], state: HiddenFixture) {
	const writes: string[] = [];
	await installCatalogueMocks(page);
	await page.route('**/test-audio/**', () => {});
	await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: { session_binding: SESSION_BINDING } }));
	await page.route('**/api/library', (route) => route.fulfill({
		headers: { 'x-nntune-session-binding': SESSION_BINDING },
		json: items
	}));
	await page.route((url) => url.pathname === `/v1/release-groups/${album.mbid}`, (route) => route.fulfill({
		json: {
			album: { ...album, image: undefined },
			tracks: tracks
				.filter((track) => track.release_mbid === album.release_mbid)
				.map((track) => ({ ...track, ...(track.mbid === RECORDING && { track_id: PLAY_ID }) }))
		}
	}));
	await page.route((url) => url.pathname.startsWith('/v1/me/hidden'), async (route) => {
		const method = route.request().method();
		const { pathname } = new URL(route.request().url());
		if (method === 'GET') return route.fulfill({ json: state });
		writes.push(`${method} ${pathname}`);
		const [, , , , kind, id] = pathname.split('/');
		const list = (kind === 'tracks' ? state.tracks : state.artists) as { id: string }[];
		const index = list.findIndex((entry) => entry.id === id);
		if (method === 'DELETE' && index >= 0) list.splice(index, 1);
		if (method === 'PUT' && index < 0) list.unshift({ id: id!, ...(route.request().postDataJSON() as object) });
		return route.fulfill({ json: { hidden: method === 'PUT' } });
	});
	const hiddenLoaded = page.waitForResponse((res) => new URL(res.url()).pathname === '/v1/me/hidden');
	await page.goto('/library/tracks');
	await hiddenLoaded;
	await expect(page.getByTestId('library-item')).toHaveCount(items.length);
	return writes;
}

const libraryRow = (page: Page, id: string) => page.locator(`[data-testid="library-item"][data-id="${id}"]`);
const currentQueueRow = (page: Page) => page.locator('[data-testid="queue-item"][aria-current="true"]');
const previousButton = (page: Page) =>
	page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Previous track', exact: true });

async function queueIds(page: Page, ids: string[]) {
	for (const [index, id] of ids.entries()) {
		await queueSong(libraryRow(page, id));
		await expect(page.getByTestId('queue-item').nth(index)).toHaveAttribute('data-track-id', id);
	}
}

const queueSays = (page: Page, message: string) => page.getByTestId('queue-announcement').and(page.getByText(message, { exact: true }));
const alreadyQueued = (page: Page, action: 'Play next' | 'Add to queue') =>
	queueSays(page, action === 'Play next' ? 'Already next in the queue.' : 'Already in the queue.');
/** Now playing has no artist to link to until the album song has told the Library row who it is. */
const artistKnown = (page: Page) =>
	page.getByRole('region', { name: 'About the artist', exact: true }).getByRole('link', { name: lib.stale.artist, exact: true });

/** The menu runs an action after the click, and a reload before that would lose it. `done` shows up once it has run. */
async function openAlbumAndAct(page: Page, action: 'Play next' | 'Add to queue', done: Locator) {
	await page.getByRole('main').evaluate((main, href) => {
		const link = Object.assign(document.createElement('a'), { href, textContent: 'Open fixture album' });
		main.append(link);
	}, `/album/${album.mbid}`);
	await page.getByRole('link', { name: 'Open fixture album', exact: true }).click();
	const list = page.getByRole('list', { name: `${album.title} tracks` });
	await expect(list).toBeVisible();
	await list.getByRole('button', { name: `More options for ${song.title}`, exact: true }).click();
	await expect(done).toHaveCount(0);
	await page.getByRole('menuitem', { name: action, exact: true }).click();
	await expect(done).toHaveCount(1);
}

for (const action of ['Play next', 'Add to queue'] as const) {
	test(`Now Playing keeps Show this song after UUID hide and album ${action}, deletes original UUID, and Previous returns`, async ({ page }) => {
		const writes = await openLibrary(page, [lib.stale, lib.vis], none());
		await queueIds(page, [PLAY_ID, 'vis-1']);

		await libraryRow(page, PLAY_ID).getByTestId('track-more').click();
		await page.getByRole('menuitem', { name: 'Hide this song', exact: true }).click();
		await expect.poll(() => writes).toEqual([`PUT /v1/me/hidden/tracks/${PLAY_ID}`]);

		await page.locator('#nt-player-now').click();
		const showButton = page.getByRole('button', { name: 'Show this song', exact: true });
		await expect(showButton).toBeVisible();

		await openAlbumAndAct(page, action, artistKnown(page));
		await expect(showButton).toBeVisible();
		await showButton.click();

		await expect.poll(() => writes).toEqual([
			`PUT /v1/me/hidden/tracks/${PLAY_ID}`,
			`DELETE /v1/me/hidden/tracks/${PLAY_ID}`
		]);
		await expect(page.getByRole('button', { name: 'Hide this song', exact: true })).toBeVisible();

		await openQueue(page);
		await nextButton(page).click();
		await expect(currentQueueRow(page)).toHaveAttribute('data-track-id', 'vis-1');
		await previousButton(page).click();
		await expect(currentQueueRow(page)).toHaveAttribute('data-track-id', PLAY_ID);
	});
}

test('Add all to queue preserves artist block when duplicate Library rows put artist only on the first', async ({ page }) => {
	const rich = { id: RECORDING, title: song.title, artist: song.artist, artist_mbid: ARTIST, streamUrl: '/test-audio/rich', occurrence_key: 'job-b:1' };
	const stale = { id: RECORDING, title: song.title, streamUrl: '/test-audio/rich', occurrence_key: 'job-a:1' };
	await openLibrary(page, [lib.cur, rich, stale, lib.vis], byArtist());

	await pageAction(page, 'Add all to queue');
	await openQueue(page);
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
	await expect(currentQueueRow(page)).toHaveAttribute('data-track-id', 'cur-1');

	await nextButton(page).click();
	await expect(currentQueueRow(page)).toHaveAttribute('data-track-id', 'vis-1');
});

for (const action of ['Play next', 'Add to queue'] as const) {
	for (const [label, fixture] of [['hidden recording', byRecording], ['blocked artist', byArtist]] as const) {
		armedTest(`queue reload keeps ${label} skipped after stale Library row enrichment via ${action}`, async ({ page }) => {
			await page.route((url) => url.pathname.startsWith('/v1/plays/'), (route) => route.abort());
			await openLibrary(page, [lib.cur, lib.stale, lib.vis], fixture());
			await queueIds(page, ['cur-1', PLAY_ID, 'vis-1']);
			await openAlbumAndAct(page, action, alreadyQueued(page, action));

			const hiddenRequested = Promise.withResolvers<void>();
			const releaseHidden = Promise.withResolvers<void>();
			await page.route('**/v1/me/hidden', async (route) => {
				hiddenRequested.resolve();
				await releaseHidden.promise;
				await route.fulfill({ json: fixture() });
			});
			try {
				await page.goto('/library/tracks');
				await expect(page.getByTestId('library-item')).toHaveCount(3);
				await openQueue(page);
				await expect(page.getByTestId('queue-item')).toHaveCount(3);
				await expect(currentQueueRow(page)).toHaveAttribute('data-track-id', 'cur-1');
				await hiddenRequested.promise;
				await nextButton(page).click();
			} finally {
				releaseHidden.resolve();
			}
			await expect(currentQueueRow(page)).toHaveAttribute('data-track-id', 'vis-1');
		});
	}
}

test('Now Playing one Show click clears both play-UUID and recording-UUID hides and lets Previous return', async ({ page }) => {
	const bothHidden: HiddenFixture = {
		tracks: [
			{ id: RECORDING, title: song.title, artist: song.artist },
			{ id: PLAY_ID, title: 'Library Copy', artist: 'Lead & Guest' }
		],
		artists: []
	};
	const writes = await openLibrary(page, [lib.stale, lib.vis], bothHidden);
	await queueIds(page, [PLAY_ID, 'vis-1']);

	await page.locator('#nt-player-now').click();
	await openAlbumAndAct(page, 'Add to queue', artistKnown(page));
	const showButton = page.getByRole('button', { name: 'Show this song', exact: true });
	await expect(showButton).toBeVisible();
	await showButton.click();

	await expect.poll(() => writes).toEqual([
		`DELETE /v1/me/hidden/tracks/${RECORDING}`,
		`DELETE /v1/me/hidden/tracks/${PLAY_ID}`
	]);
	await expect(page.getByRole('button', { name: 'Hide this song', exact: true })).toBeVisible();

	await openQueue(page);
	await nextButton(page).click();
	await expect(currentQueueRow(page)).toHaveAttribute('data-track-id', 'vis-1');
	await previousButton(page).click();
	await expect(currentQueueRow(page)).toHaveAttribute('data-track-id', PLAY_ID);
});

armedTest('album song queued first keeps blocked artist across reload against an artist-less Library row', async ({ page }) => {
	await page.route((url) => url.pathname.startsWith('/v1/plays/'), (route) => route.abort());
	await openLibrary(page, [lib.cur, { id: RECORDING, title: 'Library Copy', artist: 'Lead & Guest' }, lib.vis], byArtist());
	await page.route((url) => url.pathname === `/v1/release-groups/${album.mbid}`, (route) => route.fulfill({
		json: {
			album: { ...album, image: undefined },
			tracks: tracks.filter((track) => track.release_mbid === album.release_mbid)
		}
	}));
	await queueIds(page, ['cur-1']);
	await openAlbumAndAct(page, 'Add to queue', queueSays(page, `Added ${song.title} to the queue.`));
	await page.goBack();
	await queueSong(libraryRow(page, 'vis-1'));
	await expect(page.getByTestId('queue-item')).toHaveCount(3);

	const hiddenReloaded = page.waitForResponse((res) => new URL(res.url()).pathname === '/v1/me/hidden');
	await page.goto('/library/tracks');
	await hiddenReloaded;
	await expect(page.getByTestId('library-item')).toHaveCount(3);
	await openQueue(page);
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
	await expect(currentQueueRow(page)).toHaveAttribute('data-track-id', 'cur-1');

	await nextButton(page).click();
	await expect(currentQueueRow(page)).toHaveAttribute('data-track-id', 'vis-1');
});

armedTest('a song queued from Liked Songs still skips its blocked artist after reload', async ({ page }) => {
	await page.route((url) => url.pathname.startsWith('/v1/plays/'), (route) => route.abort());
	const writes = await openLibrary(page, [lib.cur, { id: RECORDING, title: song.title, artist: song.artist }, lib.vis], none());
	await page.route('**/v1/me/likes', (route) => route.fulfill({
		json: { session_binding: SESSION_BINDING, items: [
			{ kind: 'track', target_id: RECORDING, release_mbid: song.release_mbid, created_at: 1_700_000_000 }
		] }
	}));
	await page.route((url) => url.pathname === `/v1/tracks/${RECORDING}`, (route) => route.fulfill({
		json: { ...song, track_id: RECORDING }
	}));
	await queueIds(page, ['cur-1']);

	await page.getByRole('link', { name: /^Liked Songs/ }).click();
	const likedRow = page.getByRole('main').getByRole('listitem').filter({ hasText: song.title });
	await queueSong(likedRow);
	await expect(page.getByTestId('queue-item').nth(1)).toHaveAttribute('data-track-id', RECORDING);

	await likedRow.getByTestId('track-more').click();
	await page.getByRole('menuitem', { name: 'Don’t play this artist', exact: true }).click();
	await expect.poll(() => writes).toEqual([`PUT /v1/me/hidden/artists/${ARTIST}`]);
	await visitNewSongs(page);
	await queueSong(libraryRow(page, 'vis-1'));
	await expect(page.getByTestId('queue-item')).toHaveCount(3);

	const hiddenReloaded = page.waitForResponse((response) => new URL(response.url()).pathname === '/v1/me/hidden');
	await page.reload();
	await hiddenReloaded;
	await expect(page.getByTestId('library-item')).toHaveCount(3);
	await openQueue(page);
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
	await expect(page.getByTestId('queue-item').nth(1)).toHaveAttribute('data-track-id', RECORDING);
	await expect(currentQueueRow(page)).toHaveAttribute('data-track-id', 'cur-1');

	await nextButton(page).click();
	await expect(currentQueueRow(page)).toHaveAttribute('data-track-id', 'vis-1');
});

armedTest('reload restores an ordinary Library queue of 1,678 songs', async ({ page }) => {
	const items = Array.from({ length: 1_678 }, (_, index) => ({
		id: `60000000-0000-4000-8000-${String(index).padStart(12, '0')}`,
		title: `Song ${String(index).padStart(4, '0')}`,
		artist: song.artist,
		artist_mbid: ARTIST
	}));
	await openLibrary(page, items, none());
	await pageAction(page, 'Add all to queue');
	await openQueue(page);
	const position = page.getByTestId('queue-position');
	await expect(position).toContainText('of 1678');
	const selected = await position.innerText();

	await page.reload();
	await openQueue(page);
	await expect(position).toHaveText(selected);
});

async function delayGrant(page: Page, trackId: string) {
	const grantRequested = Promise.withResolvers<string>();
	const releaseGrant = Promise.withResolvers<void>();
	const grantedTracks: string[] = [];
	const mediaTracks = new Set<string>();
	await page.route('**/v1/plays', async (route) => {
		const body = route.request().postDataJSON() as { track_id: string; session_id: string; check?: boolean };
		if (body.check) return route.fulfill({ json: { turnstile: null, playing: false } });
		grantedTracks.push(body.track_id);
		const playId = `pending-grant-${grantedTracks.length}`;
		if (body.track_id === trackId) {
			grantRequested.resolve(body.session_id);
			await releaseGrant.promise;
		}
		await route.fulfill({
			json: {
				trackId: body.track_id,
				playbackSessionId: body.session_id,
				sessionBinding: SESSION_BINDING,
				playId,
				durationMs: 14_000
			}
		});
	});
	await page.route('**/v1/plays/media/**', (route) => {
		mediaTracks.add(new URL(route.request().url()).pathname.split('/')[4]!);
		return serveFlac(route, tone.body);
	});
	return { grantRequested, releaseGrant, grantedTracks, mediaTracks };
}

armedTest('duplicate-only album enrichment during a pending play grant preserves playback and merged identity', async ({ page }) => {
	const { grantRequested, releaseGrant, grantedTracks } = await delayGrant(page, 'cur-1');
	await openLibrary(page, [lib.cur, lib.stale, lib.vis], byRecording());
	await queueIds(page, ['cur-1', PLAY_ID, 'vis-1']);
	await page.getByRole('main').evaluate((main, href) => {
		const link = Object.assign(document.createElement('a'), { href, textContent: 'Open fixture album' });
		main.append(link);
	}, `/album/${album.mbid}`);
	await page.getByRole('link', { name: 'Open fixture album', exact: true }).click();
	const list = page.getByRole('list', { name: `${album.title} tracks` });
	await expect(list).toBeVisible();

	await page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Play', exact: true }).click();
	const sessionId = await grantRequested.promise;

	try {
		await list.getByRole('button', { name: `More options for ${song.title}`, exact: true }).click();
		await page.getByRole('menuitem', { name: 'Add to queue', exact: true }).click();
		await expect(page.getByTestId('queue-announcement')).toHaveText('Already in the queue.');
	} finally {
		releaseGrant.resolve();
	}

	const audio = page.getByTestId('audio-player');
	await expect(audio).toHaveAttribute('src', `/v1/plays/media/cur-1/${sessionId}/pending-grant-1`);
	await expect.poll(() => audio.evaluate((node: HTMLAudioElement) => !node.paused && node.currentTime > 0)).toBe(true);
	await openQueue(page);
	await nextButton(page).click();
	await expect(currentQueueRow(page)).toHaveAttribute('data-track-id', 'vis-1');
	expect(grantedTracks).toEqual(['cur-1', 'vis-1']);
});

for (const [action, label, fixture, expected] of [
	['Next', 'hidden recording', byRecording, 'vis-1'],
	['Next', 'blocked artist', byArtist, 'vis-1'],
	['Previous', 'hidden recording', byRecording, 'vis-1'],
	['natural end', 'blocked artist', byArtist, 'vis-1'],
	['repeat wrap', 'hidden recording', byRecording, 'vis-1'],
	['Next', 'visible recording', none, PLAY_ID],
	['explicit selection', 'hidden recording', byRecording, PLAY_ID]
] as const) {
	armedTest(`pending ${action} grant with album enrichment of a ${label}`, async ({ page }) => {
		await pinEndOfTrackAdvance(page);
		const { grantRequested, releaseGrant, grantedTracks, mediaTracks } = await delayGrant(page, PLAY_ID);
		await openLibrary(page, [lib.cur, lib.stale, lib.vis], fixture());
		const order = action === 'Previous' ? ['vis-1', PLAY_ID, 'cur-1']
			: action === 'repeat wrap' ? [PLAY_ID, 'vis-1', 'cur-1'] : ['cur-1', PLAY_ID, 'vis-1'];
		await queueIds(page, order);
		if (action === 'repeat wrap') await setRepeat(page, 'queue');
		const choose = (title: string) => page.getByTestId('queue-item').getByRole('button', { name: queuedPlayName(title) }).click();
		await choose(lib.cur.title);
		const audio = page.getByTestId('audio-player');
		await expect.poll(() => audio.evaluate((node: HTMLAudioElement) => !node.paused && node.currentTime > 0)).toBe(true);

		if (action === 'Previous') await previousButton(page).click();
		else if (action === 'Next') await nextButton(page).click();
		else if (action === 'explicit selection') await choose(lib.stale.title);
		else await audio.evaluate((node: HTMLAudioElement) => { node.currentTime = node.duration - 0.5; });

		try {
			await grantRequested.promise;
			await openAlbumAndAct(page, 'Add to queue', alreadyQueued(page, 'Add to queue'));
			await expect(currentQueueRow(page)).toHaveAttribute('data-track-id', 'cur-1');
		} finally {
			releaseGrant.resolve();
		}

		await expect.poll(() => audio.evaluate((node: HTMLAudioElement) =>
			!node.paused && node.currentTime > 0 && !node.currentSrc.includes('/cur-1/'))).toBe(true);
		expect([...mediaTracks]).toEqual(['cur-1', expected]);
		await expect(currentQueueRow(page)).toHaveAttribute('data-track-id', expected);
		expect(grantedTracks).toEqual(expected === PLAY_ID ? ['cur-1', PLAY_ID] : ['cur-1', PLAY_ID, 'vis-1']);
	});
}
