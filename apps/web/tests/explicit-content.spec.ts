import { expect, test } from '@playwright/test';
import { installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';
import { installPlaylistMocks, PlaylistApi } from './fixtures/playlist-mocks.js';
import { installSearchMocks } from './fixtures/search-mocks.js';

for (const width of [1280, 390]) test(`Allow explicit content off hides songs marked explicit on Search, All and Songs, at ${width}px, and keeps clean and unmarked ones`, async ({ page }) => {
	await page.setViewportSize({ width, height: 844 });
	await installSearchMocks(page);
	const [marked, clean, unmarked] = [tracks[0]!, tracks[1]!, tracks[3]!].map(({ medium_no: _m, track_no: _t, ...row }, index) => ({ ...row, track_id: row.mbid, ...(index < 2 && { explicit: index === 0 }) }));
	await page.route('**/v1/search?*', (route) => route.fulfill({ json: { query: 'Aurora', artists: [], albums: [], tracks: [marked, clean, unmarked] } }));
	const songs = page.getByRole('main').getByRole('list', { name: 'Songs' });
	const row = (title: string) => songs.getByRole('button', { name: `More options for ${title}`, exact: true });
	for (const path of ['/search?q=Aurora', '/search?q=Aurora&type=songs']) {
		await page.goto(path);
		await expect(row(marked.title)).toBeVisible();
		await page.goto('/settings');
		const allow = page.getByRole('switch', { name: 'Allow explicit content' });
		if (await allow.isChecked()) await allow.click();
		await expect(allow).not.toBeChecked();
		await page.goto(path);
		await expect(row(clean.title)).toBeVisible();
		await expect(row(unmarked.title)).toBeVisible();
		await expect(row(marked.title)).toHaveCount(0);
		await expect(page.getByRole('main').getByRole('status')).toHaveText('2 results for “Aurora”.');
		await page.goto('/settings');
		await allow.click();
		await expect(allow).toBeChecked();
	}
});

for (const allow of [true, false]) test(`a playlist's Play and Shuffle ${allow ? 'may start on' : 'skip'} a song marked explicit when Allow explicit content is ${allow ? 'on' : 'off'}`, async ({ page }) => {
	const [marked, clean] = [tracks[0]!, tracks[1]!];
	const rows = [marked, clean].map(({ medium_no: _m, track_no: _t, ...row }, index) => ({ ...row, track_id: row.mbid, ...(index === 0 && { explicit: true }) }));
	await page.addInitScript((explicit) => localStorage.setItem('nntune:preferences:v1', JSON.stringify({ explicit })), allow);
	await installCatalogueMocks(page);
	await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p1', name: 'Road trip', track_mbids: [marked.mbid, clean.mbid] }] }));
	await page.route('**/v1/tracks/*', (route) => route.fulfill({ json: rows.find((row) => route.request().url().endsWith(row.mbid)) }));
	await page.route('**/v1/me/hidden', (route) => route.fulfill({ json: { tracks: [], artists: [] } }));
	await page.route('**/v1/me/taste-exclusions', (route) => route.fulfill({ json: { items: [] } }));
	await page.addInitScript(() => { Math.random = () => 0.75; });
	const main = page.getByRole('main');
	const nowPlaying = page.getByRole('link', { name: /Now Playing$/ });
	for (const action of ['Play Road trip', 'Shuffle']) {
		await page.goto('/playlist/p1');
		await expect(main.getByRole('list', { name: 'Road trip tracks' }).getByRole('listitem')).toHaveCount(2);
		await main.getByRole('button', { name: action, exact: true }).click();
		await expect(nowPlaying).toContainText(`${(allow ? marked : clean).title} — `);
	}
});
