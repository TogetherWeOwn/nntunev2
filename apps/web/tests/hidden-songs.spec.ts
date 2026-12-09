import { expect, test, type Page } from '@playwright/test';
import { albums, artists, tracks } from './fixtures/catalogue-mocks.js';
import { installSearchMocks } from './fixtures/search-mocks.js';

type Hidden = { tracks: { id: string; title: string; artist: string }[]; artists: { id: string; name: string }[] };

/** Serves /v1/me/hidden from `state` and records every write. */
async function installHiddenMock(page: Page, state: Hidden) {
	const writes: string[] = [];
	await page.route((url) => url.pathname.startsWith('/v1/me/hidden'), async (route) => {
		const request = route.request();
		const method = request.method();
		const { pathname } = new URL(request.url());
		if (method === 'GET') return route.fulfill({ json: state });
		writes.push(`${method} ${pathname}`);
		const [, , , , kind, id] = pathname.split('/');
		const list = (kind === 'tracks' ? state.tracks : state.artists) as { id: string }[];
		const at = list.findIndex((item) => item.id === id);
		if (method === 'DELETE' && at >= 0) list.splice(at, 1);
		if (method === 'PUT' && at < 0) {
			const body = request.postDataJSON() as { title?: string; artist?: string; name?: string };
			if (kind === 'tracks') state.tracks.unshift({ id, title: body.title!, artist: body.artist! });
			else state.artists.unshift({ id, name: body.name! });
		}
		return route.fulfill({ json: { hidden: method === 'PUT' } });
	});
	return writes;
}

test('Settings says when nothing is hidden', async ({ page }) => {
	await installSearchMocks(page);
	await installHiddenMock(page, { tracks: [], artists: [] });
	await page.goto('/settings');
	const section = page.getByRole('region', { name: 'Hidden songs and artists' });
	await expect(section.getByText('Nothing hidden')).toBeVisible();
});

test('Settings lists hidden songs and artists and Unhide removes one', async ({ page }) => {
	await installSearchMocks(page);
	const song = tracks[0]!;
	const writes = await installHiddenMock(page, {
		tracks: [{ id: song.mbid, title: song.title, artist: song.artist }],
		artists: [{ id: artists[1]!.mbid, name: artists[1]!.name }]
	});
	await page.goto('/settings');
	const section = page.getByRole('region', { name: 'Hidden songs and artists' });
	await expect(section.getByText(artists[1]!.name)).toBeVisible();
	await expect(section.getByText(song.title)).toBeVisible();

	await section.getByRole('button', { name: `Show ${song.title} again` }).click();
	await expect(section.getByText(song.title)).toHaveCount(0);
	await section.getByRole('button', { name: `Play ${artists[1]!.name} again` }).click();
	await expect(section.getByText('Nothing hidden')).toBeVisible();
	await expect.poll(() => writes).toEqual([`DELETE /v1/me/hidden/tracks/${song.mbid}`, `DELETE /v1/me/hidden/artists/${artists[1]!.mbid}`]);
});

test('an album row menu hides the song and blocks the artist, and the row can be unhidden', async ({ page }) => {
	await installSearchMocks(page);
	const writes = await installHiddenMock(page, { tracks: [], artists: [] });
	const album = albums[0]!;
	const song = tracks.find((row) => row.release_mbid === album.release_mbid)!;
	await page.goto(`/album/${album.mbid}`);
	const list = page.getByRole('list', { name: `${album.title} tracks` });
	const row = list.getByRole('listitem').filter({ hasText: song.title }).first();

	await row.getByRole('button', { name: `More options for ${song.title}` }).click();
	await expect(page.getByRole('menuitem', { name: "Don’t play this artist" })).toBeVisible();
	await page.getByRole('menuitem', { name: 'Hide this song' }).click();
	await expect(row.getByText('Hidden')).toBeVisible();
	await expect.poll(() => writes).toEqual([`PUT /v1/me/hidden/tracks/${song.mbid}`]);

	await row.getByRole('button', { name: `More options for ${song.title}` }).click();
	await expect(page.getByRole('menuitem', { name: 'Show this song' })).toBeVisible();
	await page.keyboard.press('Escape');
	await row.getByRole('button', { name: `Unhide ${song.title}` }).click();
	await expect(row.getByText('Hidden')).toHaveCount(0);

	await row.getByRole('button', { name: `More options for ${song.title}` }).click();
	await page.getByRole('menuitem', { name: "Don’t play this artist" }).click();
	await expect(row.getByText('Hidden')).toBeVisible();
	await expect.poll(() => writes.at(-1)).toBe(`PUT /v1/me/hidden/artists/${album.artist_mbid}`);
});
