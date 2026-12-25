import { expect, test as base, type Page } from '@playwright/test';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { albums, installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';
import { installPlaylistMocks } from './fixtures/playlist-mocks.js';
import { withIsolatedViteFixture } from './vite-fixture.helpers.js';

const webRoot = decodeURIComponent(new URL('../', import.meta.url).pathname);
const serve = (fixture: string) => async ({}, use: (origin: string) => Promise<void>) => {
	await withIsolatedViteFixture({
		configFile: false,
		mode: 'browser-fixtures',
		root: `${webRoot}tests/fixtures/${fixture}/`,
		publicDir: `${webRoot}static`,
		resolve: { alias: { '#lib': `${webRoot}src/lib`, '$app/env/public': `${webRoot}tests/fixtures/library-public-env.ts`, '$app/navigation': `${webRoot}tests/fixtures/playlist/navigation.ts`, '$app/state': `${webRoot}tests/fixtures/library-page/state.ts` } },
		plugins: [svelte({ configFile: false, compilerOptions: { runes: true } })],
		server: { host: '127.0.0.1', port: 0, fs: { allow: [webRoot] } }
	}, use);
};
const test = base.extend<object, { library: string; playlist: string }>({
	library: [serve('library-page'), { scope: 'worker' }],
	playlist: [serve('playlist'), { scope: 'worker' }]
});

const drift = tracks[0]!, reprise = tracks[1]!, velvet = tracks[4]!;
const song = (trackName: string, artistName: string, albumName: string, n: number) =>
	({ track: { trackName, artistName, albumName, trackUri: `synthetic:track:${n}` }, episode: null, localTrack: null });
const first = song(drift.title, drift.artist, drift.release, 1);
const missing = song('Harbor Rehearsal', 'Tide Room', 'Unreleased', 2);
const file = JSON.stringify({ playlists: [{ name: 'Moved house', items: [
	first,
	missing,
	song(reprise.title, reprise.artist, 'Live', 3),
	first,
	{ track: null, episode: { episodeName: 'Harbor Talk', showName: 'Tide Radio', episodeUri: 'synthetic:episode:1' }, localTrack: null },
	missing,
	{ track: null, episode: null, localTrack: { trackName: 'Kitchen Demo' } },
	song(velvet.title, velvet.artist, velvet.release, 4)
] }] });

const choice = (row: (typeof tracks)[number], release_mbid = row.release_mbid) => ({
	track_mbid: row.mbid, release_mbid, title: row.title, artist: row.artist, album: row.release, year: row.year,
	duration_ms: row.duration_ms, track_count: 2, disc_count: 1, country: null, available: true
});
const answers: Record<string, object> = {
	[drift.title]: { match: 'matched', choices: [choice(drift)] },
	[velvet.title]: { match: 'matched', choices: [choice(velvet)] },
	[reprise.title]: { match: 'uncertain', choices: [choice(reprise), choice(reprise, albums[7]!.release_mbid)] }
};

type Sent = { track_mbid?: string; release_mbid?: string; title?: string; artist?: string; album?: string };
/** Holds what the page confirms and reads it back as the API does: a song's first copy is named by its recording, any other row by an id of its own. */
async function installImport(page: Page) {
	const api = await installPlaylistMocks(page);
	const saved: { source: string; name: string; rows: Sent[] }[] = [];
	await page.route((url) => /^\/v1\/me\/playlists\/(import\/|imported$)/.test(url.pathname), (route) => {
		const { pathname } = new URL(route.request().url());
		if (pathname.endsWith('/preview')) {
			const { source, rows } = route.request().postDataJSON() as { source: string; rows: { title: string }[] };
			const held = saved.some((list) => list.source === source);
			return route.fulfill({ json: { preview: 'receipt', playlist_id: held ? 'imported' : null, rows: rows.map(({ title }) => answers[title] ?? { match: 'not_found', choices: [] }) } });
		}
		if (pathname.endsWith('/confirm')) {
			const list = route.request().postDataJSON() as (typeof saved)[number];
			saved.push(list);
			const track_mbids = [...new Set(list.rows.flatMap((row) => row.track_mbid ?? []))];
			api.playlists.set('imported', { id: 'imported', name: list.name, description: '', is_public: false, folder_id: null, track_mbids, cover: false, version: 0, updated_at: 1 });
			return route.fulfill({ json: { id: 'imported', created: true } });
		}
		const { rows } = saved[0]!, seen = new Set<string>();
		const entries = rows.map((row, n) => {
			const own = !row.track_mbid || seen.has(row.track_mbid);
			if (row.track_mbid) seen.add(row.track_mbid);
			return { release_mbid: null, place: null, ...row, id: own ? `row-${n}` : row.track_mbid };
		});
		return route.fulfill({ json: { ...api.detail(api.playlists.get('imported')!), track_count: rows.length, entries } });
	});
	// A saved edition is read by its release id.
	await page.route((url) => albums.some((album) => url.pathname === `/v1/release-groups/${album.release_mbid}`), (route) => {
		const { image: _, ...album } = albums.find((row) => route.request().url().includes(row.release_mbid))!;
		return route.fulfill({ json: { album, tracks: tracks.filter((row) => row.release_mbid === album.release_mbid) } });
	});
	return saved;
}

test('an imported playlist reopens with every repeat and unresolved row in the file’s order', async ({ page, library, playlist }) => {
	await installCatalogueMocks(page);
	const saved = await installImport(page);
	const preview = async () => {
		await page.goto(`${library}/?import`);
		await page.getByLabel('Playlist file').setInputFiles({ name: 'Playlist1.json', mimeType: 'application/json', buffer: Buffer.from(file) });
		await page.getByRole('button', { name: 'Preview' }).click();
		await expect(page.getByRole('heading', { name: 'Moved house' })).toBeVisible();
	};
	await preview();
	await page.getByRole('button', { name: 'Import 8 rows' }).click();
	await expect.poll(() => page.evaluate(() => (window as unknown as { __went?: string }).__went)).toBe('/playlist/imported');
	expect(saved).toHaveLength(1);

	const rows = page.getByRole('list', { name: 'Moved house tracks' }).getByRole('listitem');
	const reads = async () => {
		await expect(rows.locator('.title')).toHaveText([
			drift.title, 'Harbor Rehearsal', reprise.title, drift.title, 'Harbor Talk', 'Harbor Rehearsal', 'Kitchen Demo', velvet.title
		]);
		// Only the rows with a song play; an unresolved one keeps the artist the file gave it.
		for (const [n, plays] of [true, false, false, true, false, false, false, true].entries()) {
			await expect(rows.nth(n).getByRole('button', { name: /Play / })).toHaveCount(plays ? 1 : 0);
		}
		await expect(rows.nth(1)).toContainText('Tide Room');
		await expect(rows.nth(4)).toContainText('Tide Radio');
	};
	await page.goto(`${playlist}/playlist/imported`);
	await reads();
	await page.reload();
	await reads();

	// The same file finds the playlist it made, and that playlist is still whole.
	await preview();
	await expect(page.getByRole('link', { name: 'Open it now' })).toHaveAttribute('href', '/playlist/imported');
	await page.goto(`${playlist}/playlist/imported`);
	await reads();
});
