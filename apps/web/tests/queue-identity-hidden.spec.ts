import { expect, test, type Page } from '@playwright/test';
import { albums, artists, installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';
import { nextButton, openQueue, pageAction, queueSong } from './helpers/library-page.js';
import { test as armed } from './helpers/private-music-fixture.js';

const armedTest = armed.extend({ baseURL: async ({ origin }, use) => use(origin) });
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
	for (const id of ids) await queueSong(libraryRow(page, id));
}

async function openAlbumAndAct(page: Page, action: 'Play next' | 'Add to queue') {
	await page.getByRole('main').evaluate((main, href) => {
		const link = Object.assign(document.createElement('a'), { href, textContent: 'Open fixture album' });
		main.append(link);
	}, `/album/${album.mbid}`);
	await page.getByRole('link', { name: 'Open fixture album', exact: true }).click();
	const list = page.getByRole('list', { name: `${album.title} tracks` });
	await expect(list).toBeVisible();
	await list.getByRole('button', { name: `More options for ${song.title}`, exact: true }).click();
	await page.getByRole('menuitem', { name: action, exact: true }).click();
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

		await openAlbumAndAct(page, action);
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
			await openAlbumAndAct(page, action);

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
	}
}
