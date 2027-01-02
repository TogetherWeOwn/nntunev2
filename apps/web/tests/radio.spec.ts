import { expect, test, type Page } from '@playwright/test';
import type { NewSong } from '../src/lib/api/playlist-client.js';
import { installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';
import { installPlaylistMocks, PlaylistApi } from './fixtures/playlist-mocks.js';

const open = tracks.filter((track) => track.available);
const own = open.slice(0, 4).map((track) => track.mbid);
const suggestions = open.slice(4, 8);

test.beforeEach(async ({ page }) => {
	await installCatalogueMocks(page);
	await page.route('**/api/library', (route) => route.fulfill({ json: [], headers: { 'x-nntune-session-binding': `${'a'.repeat(42)}A` } }));
});

test('radio starts from a song, and Enhance and Smart Shuffle are offered on a playlist', async ({ page }) => {
	const api = await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p1', name: 'Road trip', track_mbids: [...own] }] }));
	const seeds: string[] = [];
	await page.route('**/v1/radio?*', (route) => {
		seeds.push(new URL(route.request().url()).searchParams.get('seed') ?? '');
		return route.fulfill({ json: { seeds: [], items: suggestions.map(({ art_url: _a, ...row }) => row) } });
	});
	await page.goto('/playlist/p1');
	const list = page.getByRole('list', { name: 'Road trip tracks' });
	await expect(list.getByRole('listitem')).toHaveCount(4);

	await list.getByRole('listitem').first().getByTestId('track-more').click();
	await page.getByRole('menuitem', { name: 'Go to song radio' }).click();
	await expect.poll(() => seeds).toEqual([`track:${own[0]}`]);

	await page.getByRole('button', { name: 'More options', exact: true }).click();
	await expect(page.getByRole('menuitem', { name: 'Smart Shuffle' })).toBeVisible();
	await expect(page.getByRole('menuitem', { name: 'Start playlist radio' })).toBeVisible();
	await page.keyboard.press('Escape');

	await page.getByRole('button', { name: 'Enhance' }).click();
	await expect(page.getByText('Enhanced with 4 songs.')).toBeVisible();
	const added = suggestions.map((track) => track.mbid);
	await expect.poll(() => api.playlists.get('p1')?.track_mbids).toEqual([own[0], own[1], added[0], own[2], own[3], added[1], added[2], added[3]]);

	await page.getByRole('button', { name: 'Undo' }).click();
	await expect.poll(() => api.playlists.get('p1')?.track_mbids).toEqual(own);
	await expect(list.getByRole('listitem')).toHaveCount(4);
});

for (const switched of [false, true]) test(`an unanswered Enhance after reload ${switched ? 'starts fresh for a new sign-in' : 'retries the saved batch'}`, async ({ page }) => {
	const api = await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p1', name: 'Road trip', track_mbids: [...own] }] }));
	api.loseNextEnhanceReply = true;
	const requests: { request_key: string; tracks: NewSong[] }[] = [];
	page.on('request', (request) => {
		if (request.method() === 'POST' && request.url().endsWith('/playlists/p1/tracks')) requests.push(request.postDataJSON());
	});
	let reads = 0;
	await page.route('**/v1/radio?*', (route) => {
		const items = suggestions.slice(reads, reads + 1).map(({ art_url: _a, ...row }) => row);
		reads++;
		return route.fulfill({ json: { seeds: [], items } });
	});
	await page.goto('/playlist/p1');
	const enhance = page.getByRole('button', { name: 'Enhance' });
	await enhance.click();
	await expect(page.getByText('We couldn’t enhance this playlist. Try again.')).toBeVisible();
	if (switched) {
		await page.evaluate(() => localStorage.setItem('nntune.auth.generation.v1', crypto.randomUUID()));
		api.playlists.get('p1')!.track_mbids = [...own];
	}
	await page.reload();
	await enhance.click();
	await expect(page.getByText('Enhanced with 1 song.')).toBeVisible();
	expect(requests).toHaveLength(2);
	if (switched) {
		expect(requests[1]!.request_key).not.toBe(requests[0]!.request_key);
		const suggestion = suggestions[1]!;
		expect(requests[1]!.tracks).toEqual([{
			track_mbid: suggestion.mbid,
			release_mbid: suggestion.release_mbid,
			place: { medium_no: suggestion.medium_no, track_no: suggestion.track_no }
		}]);
	} else {
		expect(requests[1]).toEqual(requests[0]);
		expect(reads).toBe(1);
	}
	await page.getByRole('button', { name: 'Undo' }).click();
	await expect(page.getByRole('list', { name: 'Road trip tracks' }).getByRole('listitem')).toHaveCount(4);
});

for (const allow of [true, false]) test(`a playlist's Play and Shuffle ${allow ? 'may start on' : 'skip'} a song marked explicit when Allow explicit content is ${allow ? 'on' : 'off'}`, async ({ page }) => {
	const [marked, clean] = [tracks[0]!, tracks[1]!];
	const rows = [marked, clean].map(({ medium_no: _m, track_no: _t, ...row }, index) => ({ ...row, track_id: row.mbid, ...(index === 0 && { explicit: true }) }));
	await page.addInitScript((explicit) => localStorage.setItem('nntune:preferences:v1', JSON.stringify({ explicit })), allow);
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

test('with Allow explicit content off, a picked song marked explicit plays and the other marked songs are left out of the queue', async ({ page }) => {
	const [picked, marked, clean] = [open[0]!, open[1]!, open[2]!];
	const rows = [picked, marked, clean].map(({ medium_no: _m, track_no: _t, ...row }, index) => ({ ...row, track_id: row.mbid, ...(index < 2 && { explicit: true }) }));
	await page.addInitScript(() => localStorage.setItem('nntune:preferences:v1', JSON.stringify({ explicit: false })));
	await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p1', name: 'Road trip', track_mbids: rows.map((row) => row.mbid) }] }));
	await page.route('**/v1/tracks/*', (route) => route.fulfill({ json: rows.find((row) => route.request().url().endsWith(row.mbid)) }));
	await quiet(page);
	await page.goto('/playlist/p1');
	await page.getByRole('button', { name: `1. Play ${picked.title}`, exact: true }).click();
	await expect(page.getByRole('link', { name: /Now Playing$/ })).toContainText(`${picked.title} — `);
	await page.keyboard.press('Alt+Shift+KeyQ');
	await expect(page).toHaveURL(/\/queue$/);
	await expect(page.getByRole('button', { name: `Play ${clean.title} — ` })).toBeVisible();
	await expect(page.getByRole('button', { name: `Play ${marked.title} — ` })).toHaveCount(0);
});

test('a song picked in the queue panel is not replaced by a radio that answers later', async ({ page }) => {
	const [first, second, late] = [tracks[0]!, tracks[1]!, tracks[6]!];
	expect([first, second, late].every((track) => track.available)).toBe(true);
	await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p1', name: 'Road trip', track_mbids: [first.mbid, second.mbid] }] }));
	await page.route('**/v1/me/hidden', (route) => route.fulfill({ json: { tracks: [], artists: [] } }));
	await page.route('**/v1/me/taste-exclusions', (route) => route.fulfill({ json: { items: [] } }));
	let release!: () => void;
	const held = new Promise<void>((resolve) => (release = resolve));
	let asked = false;
	await page.route('**/v1/radio?*', async (route) => {
		asked = true;
		await held;
		await route.fulfill({ json: { seeds: [], items: [{ ...late, track_id: late.mbid }] } });
	});
	const nowPlaying = page.getByRole('link', { name: /Now Playing$/ });
	await page.goto('/playlist/p1');
	await page.getByRole('button', { name: `1. Play ${first.title}`, exact: true }).click();
	await expect(nowPlaying).toContainText(`${first.title} — `);
	await page.getByRole('button', { name: 'More options', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Start playlist radio' }).click();
	await expect.poll(() => asked).toBe(true);
	await page.keyboard.press('Alt+Shift+KeyQ');
	await expect(page).toHaveURL(/\/queue$/);
	await page.getByRole('button', { name: `Play ${second.title} — ` }).click();
	await expect(nowPlaying).toContainText(`${second.title} — `);
	release();
	await page.waitForTimeout(1500);
	await expect(nowPlaying).toContainText(`${second.title} — `);
});

const quiet = async (page: Page, blockedArtist?: (typeof tracks)[number]) => {
	await page.route('**/v1/me/hidden', (route) => route.fulfill({ json: { tracks: [], artists: blockedArtist ? [{ id: blockedArtist.artist_mbid, name: blockedArtist.artist }] : [] } }));
	await page.route('**/v1/me/taste-exclusions', (route) => route.fulfill({ json: { items: [] } }));
};

test('Shuffle and Smart Shuffle skip a song by a blocked artist when another is available', async ({ page }) => {
	const [blocked, alternative] = [tracks[0]!, tracks[4]!];
	expect(blocked.available && alternative.available && blocked.artist_mbid !== alternative.artist_mbid).toBe(true);
	await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p1', name: 'Road trip', track_mbids: [blocked.mbid, alternative.mbid] }] }));
	await quiet(page, blocked);
	await page.route('**/v1/radio?*', (route) => route.fulfill({ json: { seeds: [], items: [] } }));
	await page.addInitScript(() => { Math.random = () => 0.75; });
	const nowPlaying = page.getByRole('link', { name: /Now Playing$/ });
	for (const action of ['Shuffle', 'Smart Shuffle']) {
		await page.goto('/playlist/p1');
		const list = page.getByRole('list', { name: 'Road trip tracks' });
		await expect(list.getByRole('listitem')).toHaveCount(2);
		await expect(list.getByRole('button', { name: `Unhide ${blocked.title}` })).toBeVisible();
		if (action === 'Shuffle') await page.getByRole('main').getByRole('button', { name: action, exact: true }).click();
		else {
			await page.getByRole('button', { name: 'More options', exact: true }).click();
			await page.getByRole('menuitem', { name: action }).click();
		}
		await expect(nowPlaying).toContainText(`${alternative.title} — `);
	}
});

test('radio starts on the first song by an artist the member has not blocked', async ({ page }) => {
	const [blocked, allowed, seed] = [tracks[0]!, tracks[4]!, tracks[6]!];
	expect([blocked, allowed, seed].every((track) => track.available) && blocked.artist_mbid !== allowed.artist_mbid).toBe(true);
	await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p1', name: 'Road trip', track_mbids: [seed.mbid, blocked.mbid] }] }));
	await quiet(page, blocked);
	await page.route('**/v1/radio?*', (route) => route.fulfill({ json: { seeds: [], items: [blocked, allowed].map((track) => ({ ...track, track_id: track.mbid })) } }));
	await page.goto('/playlist/p1');
	const list = page.getByRole('list', { name: 'Road trip tracks' });
	await expect(list.getByRole('listitem')).toHaveCount(2);
	await expect(list.getByRole('button', { name: `Unhide ${blocked.title}` })).toBeVisible();
	await page.getByRole('button', { name: 'More options', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Start playlist radio' }).click();
	await expect(page.getByRole('link', { name: /Now Playing$/ })).toContainText(`${allowed.title} — `);
});

test('a song picked in the playlist is not replaced by a radio that answers later', async ({ page }) => {
	const [first, second, late] = [tracks[0]!, tracks[1]!, tracks[6]!];
	expect([first, second, late].every((track) => track.available)).toBe(true);
	await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p1', name: 'Road trip', track_mbids: [first.mbid, second.mbid] }] }));
	await quiet(page);
	let release!: () => void;
	const held = new Promise<void>((resolve) => (release = resolve));
	let asked = false;
	await page.route('**/v1/radio?*', async (route) => {
		asked = true;
		await held;
		await route.fulfill({ json: { seeds: [], items: [{ ...late, track_id: late.mbid }] } });
	});
	const nowPlaying = page.getByRole('link', { name: /Now Playing$/ });
	await page.goto('/playlist/p1');
	const list = page.getByRole('list', { name: 'Road trip tracks' });
	await expect(list.getByRole('listitem')).toHaveCount(2);
	await page.getByRole('button', { name: 'More options', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Start playlist radio' }).click();
	await expect.poll(() => asked).toBe(true);
	await list.getByRole('button', { name: `2. Play ${second.title}` }).click();
	await expect(nowPlaying).toContainText(`${second.title} — `);
	const answered = page.waitForResponse('**/v1/radio?*');
	release();
	await answered;
	await page.waitForTimeout(1500);
	await expect(nowPlaying).toContainText(`${second.title} — `);
});
