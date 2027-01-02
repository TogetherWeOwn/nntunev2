import AxeBuilder from '@axe-core/playwright';
import { expect, test as base, type Page, type Route } from '@playwright/test';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { mkdir } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { installCatalogueMocks, tracks } from '../fixtures/catalogue-mocks.js';
import { installPlaylistMocks, PlaylistApi } from '../fixtures/playlist-mocks.js';
import { routeOnce } from '../helpers/route-once.js';
import { withIsolatedViteFixture } from '../vite-fixture.helpers.js';

const webRoot = decodeURIComponent(new URL('../../', import.meta.url).pathname);
const shotDir = process.env['SHOT_DIR'];
const photo = fileURLToPath(new URL('../fixtures/approved-design/north.webp', import.meta.url));
const test = base.extend<object, { origin: string }>({
	origin: [async ({}, use) => {
		await withIsolatedViteFixture({
			configFile: false,
			mode: 'browser-fixtures',
			root: `${webRoot}tests/fixtures/playlist/`,
			publicDir: `${webRoot}static`,
			resolve: { alias: { '#lib': `${webRoot}src/lib`, '$app/env/public': `${webRoot}tests/fixtures/library-public-env.ts`, '$app/navigation': `${webRoot}tests/fixtures/playlist/navigation.ts`,
				'$app/state': `${webRoot}tests/fixtures/artist-page/state.ts` } },
			plugins: [svelte({ configFile: false, compilerOptions: { runes: true } })],
			server: { host: '127.0.0.1', port: 0, fs: { allow: [webRoot] } }
		}, use);
	}, { scope: 'worker' }]
});

const mixed = [0, 3, 4, 7, 2].map((n) => tracks[n]!.mbid).concat('4000ffff-0000-4000-8000-00000000ffff');
const seed = () => new PlaylistApi({
	playlists: [
		{ id: 'mix', name: 'Late night drive', description: 'Slow roads and neon.', track_mbids: [...mixed] },
		{ id: 'empty', name: 'Fresh start' },
		{ id: 'other', name: 'Focus', track_mbids: [tracks[1]!.mbid] }
	],
	folders: [{ id: 'f1', name: 'Workouts' }],
	shared: [{ id: 'shared', name: 'Rainy day', description: 'Shared by another member.', track_mbids: [tracks[0]!.mbid, tracks[3]!.mbid] }]
});

async function open(page: Page, origin: string, id: string, api = seed()) {
	await installCatalogueMocks(page);
	await installPlaylistMocks(page, api);
	await page.goto(`${origin}/playlist/${id}`);
	return api;
}
const went = (page: Page) => page.evaluate(() => (window as unknown as { __went?: string }).__went);
const menu = (page: Page) => page.getByRole('menu', { name: 'More options' });

test('a playlist shows what resolves, dims what cannot play and removes a row from its menu', async ({ page, origin }) => {
	const api = await open(page, origin, 'mix');
	await expect(page.getByRole('heading', { level: 1, name: 'Late night drive' })).toBeVisible();
	await expect(page.getByText('Slow roads and neon.')).toBeVisible();
	await expect(page.getByText('6 songs')).toBeVisible();
	const list = page.getByRole('list', { name: 'Late night drive tracks' });
	await expect(list.getByRole('button', { name: 'Play Northern Drift' })).toBeVisible();
	await expect(list.getByRole('listitem')).toHaveCount(6);
	await expect(list.getByRole('listitem').filter({ hasText: 'Unavailable track' })).toHaveCount(2);
	await expect(page.getByRole('button', { name: 'Play Late night drive' })).toBeEnabled();
	await list.getByRole('button', { name: 'More options for Unavailable track' }).first().click();
	await page.getByRole('menuitem', { name: 'Remove from this playlist' }).click();
	await expect(list.getByRole('listitem')).toHaveCount(5);
	await expect.poll(() => api.playlists.get('mix')!.track_mbids).toEqual([...mixed.slice(0, 4), mixed[5]]);
	const { violations } = await new AxeBuilder({ page }).analyze();
	expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical').map(({ id, nodes }) => [id, nodes.map((n) => n.html)])).toEqual([]);
});

test('a song we don’t have still goes into another playlist from its menu', async ({ page, origin }) => {
	const missing = tracks[2]!;
	const api = seed();
	await installCatalogueMocks(page);
	await installPlaylistMocks(page, api);
	await page.route('**/v1/me/settings', (route) => route.fulfill({ json: { show_unavailable: true } }));
	await page.route(`**/v1/tracks/${missing.mbid}`, (route) => route.fulfill({ json: { ...missing, available: false } }));
	await page.goto(`${origin}/playlist/mix`);
	const list = page.getByRole('list', { name: 'Late night drive tracks' });
	await list.getByRole('button', { name: `More options for ${missing.title}`, exact: true }).click();
	await page.getByRole('menuitem', { name: 'Add to playlist' }).click();
	await page.getByRole('menuitem', { name: 'Focus' }).click();
	await expect.poll(() => api.playlists.get('other')!.track_mbids).toEqual([tracks[1]!.mbid, missing.mbid]);
});

test('a playable song saves to Liked Songs by itself, and a missing one offers no save', async ({ page, origin }) => {
	const missing = tracks[2]!;
	const writes: string[] = [];
	await installCatalogueMocks(page);
	await installPlaylistMocks(page, seed());
	await page.route('**/v1/me/settings', (route) => route.fulfill({ json: { show_unavailable: true } }));
	await page.route(`**/v1/tracks/${missing.mbid}`, (route) => route.fulfill({ json: { ...missing, available: false } }));
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: { items: [], session_binding: `${'a'.repeat(42)}A` } }));
	await page.route('**/v1/me/likes/track/*', (route) => {
		const method = route.request().method(), target = new URL(route.request().url()).pathname.split('/').pop()!;
		writes.push(`${method} ${target}`);
		return route.fulfill({ json: method === 'PUT' ? { target_id: target, liked_at: 1 } : { target_id: target, liked: false } });
	});
	await page.goto(`${origin}/playlist/mix`);
	const list = page.getByRole('list', { name: 'Late night drive tracks' });
	const heart = list.getByRole('button', { name: 'Like Northern Drift', exact: true });
	await expect(heart).toHaveAttribute('aria-pressed', 'false');
	await heart.click();
	await expect(heart).toHaveAttribute('aria-pressed', 'true');
	await expect(list.getByRole('button', { name: /^Like /, pressed: true })).toHaveCount(1);
	await expect(list.getByRole('button', { name: `Like ${missing.title}`, exact: true })).toHaveCount(0);
	await heart.click();
	await expect(heart).toHaveAttribute('aria-pressed', 'false');
	expect(writes).toEqual([`PUT ${tracks[0]!.mbid}`, `DELETE ${tracks[0]!.mbid}`]);
});

test('Request on a playlist song sends the release and position it was saved on', async ({ page, origin }) => {
	const missing = tracks[2]!;
	const place = { medium_no: 2, track_no: 3 };
	const saved = { track_mbid: missing.mbid, release_mbid: missing.release_mbid, place };
	const api = seed();
	const sent: unknown[] = [];
	await installCatalogueMocks(page);
	await installPlaylistMocks(page, api);
	await page.route(/\/v1\/me\/playlists\/mix(\?positions=0)?$/, (route) => route.fulfill({ json: { ...api.detail(api.playlists.get('mix')!),
		entries: mixed.map((id) => ({ id, track_mbid: id, release_mbid: null, place: null, ...(id === missing.mbid && saved) })) } }));
	await page.route(`**/v1/tracks/${missing.mbid}?release=${missing.release_mbid}&disc=2&track=3`, (route) => route.fulfill({ json: { ...missing, ...place, available: false } }));
	await page.route('**/v1/track-requests', (route) => {
		const body = route.request().postDataJSON() as Record<string, unknown>;
		sent.push(body);
		return route.fulfill({ status: 201, json: { id: 'req1', outcome: 'created', ...body, title: missing.title, artist_name: null } });
	});
	await page.goto(`${origin}/playlist/mix`);
	const list = page.getByRole('list', { name: 'Late night drive tracks' });
	await list.getByRole('button', { name: `Request ${missing.title}` }).click();
	await expect(list.getByRole('status').filter({ hasText: 'Requested' })).toBeVisible();
	expect(sent).toEqual([{ kind: 'recording', mbid: missing.mbid, release_mbid: missing.release_mbid, place }]);
});

test('hiding unavailable tracks preserves their slots and disables reordering', async ({ page, origin }) => {
	await installCatalogueMocks(page);
	await installPlaylistMocks(page, seed());
	await page.route('**/v1/me/settings', (route) => route.fulfill({ json: { show_unavailable: false } }));
	await page.goto(`${origin}/playlist/mix`);
	const list = page.getByRole('list', { name: 'Late night drive tracks' });
	await expect(list.getByRole('listitem')).toHaveCount(4);
	await expect(list.getByRole('button', { name: /^Reorder / })).toHaveCount(0);
});

test('an empty playlist points to search and an unknown one says so', async ({ page, origin }) => {
	await open(page, origin, 'empty');
	await expect(page.getByRole('link', { name: 'Find songs' })).toHaveAttribute('href', '/search');
	await expect(page.getByRole('button', { name: 'Play Fresh start' })).toBeDisabled();
	await open(page, origin, 'nope');
	await expect(page.getByRole('heading', { name: 'We couldn’t find that playlist' })).toBeVisible();
});

test('Edit details renames, describes and covers a playlist, cropped to a small square JPEG', async ({ page, origin }) => {
	const api = await open(page, origin, 'mix');
	await page.getByRole('button', { name: 'Edit details' }).first().click();
	const dialog = page.getByRole('dialog');
	await dialog.getByLabel('Name').fill('Morning run');
	await dialog.getByLabel('Description').fill('Easy pace.');
	await dialog.locator('input[type=file]').setInputFiles(photo);
	await expect(dialog.getByRole('heading', { name: 'Crop photo' })).toBeVisible();
	const frame = dialog.getByRole('group', { name: /^Crop area/ });
	await expect(dialog.getByRole('button', { name: 'Use photo' })).toBeEnabled();
	await frame.focus();
	await page.keyboard.press('ArrowLeft');
	await page.keyboard.press('+');
	await expect(dialog.getByRole('slider', { name: 'Zoom' })).toHaveValue('1.2');
	await dialog.getByRole('button', { name: 'Use photo' }).click();
	await expect(dialog.getByRole('heading', { name: 'Edit details' })).toBeVisible();
	const upload = page.waitForRequest((request) => request.method() === 'PUT' && request.url().endsWith('/cover'));
	await dialog.getByRole('button', { name: 'Save' }).click();
	const cover = (await upload).postDataBuffer()!;
	expect(cover.subarray(0, 3).toString('hex')).toBe('ffd8ff');
	expect(cover.length).toBeLessThanOrEqual(100_000);
	let at = 2, size = [0, 0];
	while (at < cover.length) {
		const marker = cover[at + 1]!;
		if (marker >= 0xc0 && marker <= 0xc2) { size = [cover.readUInt16BE(at + 7), cover.readUInt16BE(at + 5)]; break; }
		at += 2 + cover.readUInt16BE(at + 2);
	}
	expect(size).toEqual([512, 512]);
	await expect(page.getByRole('heading', { level: 1, name: 'Morning run' })).toBeVisible();
	await expect.poll(() => api.playlists.get('mix')).toMatchObject({ name: 'Morning run', description: 'Easy pace.', cover: true });
	await expect(page.locator('header.collection img[src*="/playlist-covers/"]')).toBeVisible();
});

const editDetails = async (page: Page) => {
	await page.getByRole('button', { name: 'Edit details' }).first().click();
	return page.getByRole('dialog', { name: 'Edit details' });
};
const cut = (route: Route) => route.abort();

for (const offline of [false, true]) test(`Edit details keeps the text when ${offline ? 'the connection is gone' : 'only the save is lost'}, and Save sends it again`, async ({ page, origin }) => {
	const api = await open(page, origin, 'mix');
	await expect(page.getByRole('region', { name: 'Recommended' })).toBeVisible();
	let down = true;
	await page.route('**/v1/me/playlists**', (route) => down && (offline || route.request().method() === 'PATCH') ? cut(route) : route.fallback());
	let dialog = await editDetails(page);
	await dialog.getByLabel('Name').fill('Morning run');
	await dialog.getByLabel('Description').fill('Easy pace, then hills.');
	await dialog.getByRole('button', { name: 'Save' }).click();
	await expect(dialog).toHaveCount(0);
	// Without a connection nothing is sent, so there is nothing to check.
	await expect(page.getByText(offline ? 'We couldn’t save that change.' : 'We couldn’t check whether that change was saved.')).toBeVisible();
	const retry = page.getByRole('main').getByRole('button', { name: 'Try again' });
	if (offline) await expect(retry).toBeVisible();
	down = false;
	if (offline) await retry.click();

	dialog = await editDetails(page);
	await expect(dialog.getByLabel('Name')).toHaveValue('Morning run');
	await expect(dialog.getByLabel('Description')).toHaveValue('Easy pace, then hills.');
	await dialog.getByRole('button', { name: 'Save' }).click();
	await expect(dialog).toHaveCount(0);
	await expect.poll(() => api.playlists.get('mix')).toMatchObject({ name: 'Morning run', description: 'Easy pace, then hills.' });
	await expect(page.getByRole('heading', { level: 1, name: 'Morning run' })).toBeVisible();
});

test('Edit details keeps a cropped photo that was not saved, until Cancel', async ({ page, origin }) => {
	const api = await open(page, origin, 'mix');
	const covers: Buffer[] = [];
	await page.route('**/v1/me/playlists/mix/cover', (route) => {
		covers.push(route.request().postDataBuffer()!);
		return covers.length < 3 ? cut(route) : route.fallback();
	});
	const saveFails = async () => {
		const failed = page.waitForEvent('requestfailed', (request) => request.url().endsWith('/cover')).then(() => page.waitForResponse((response) => response.url().endsWith('/v1/me/playlists')));
		await page.getByRole('dialog').getByRole('button', { name: 'Save' }).click();
		// The library is read again once it is known whether the photo was saved.
		await failed;
	};
	let dialog = await editDetails(page);
	await dialog.locator('input[type=file]').setInputFiles(photo);
	await page.getByRole('button', { name: 'Use photo' }).click();
	await saveFails();

	dialog = await editDetails(page);
	await expect(dialog.locator('.tile img')).toHaveAttribute('src', /^blob:/);
	await expect(page.getByText('We couldn’t check whether the cover was saved.').first()).toBeVisible();
	await saveFails();
	expect(covers[1]!.equals(covers[0]!)).toBe(true);

	dialog = await editDetails(page);
	await expect(dialog.locator('.tile img')).toHaveAttribute('src', /^blob:/);
	await dialog.getByRole('button', { name: 'Cancel' }).click();
	dialog = await editDetails(page);
	await expect(dialog.getByRole('button', { name: 'Remove photo' })).toHaveCount(0);
	await dialog.getByRole('button', { name: 'Save' }).click();
	await expect(dialog).toHaveCount(0);
	expect(covers).toHaveLength(2);
	expect(api.playlists.get('mix')!.cover).toBe(false);
});

for (const first of [true, false]) for (const offline of [false, true]) test(`a rename does not bring back ${first ? 'the first' : 'another'} photo that was saved without an answer and then removed in another tab${offline ? ', after an outage' : ''}`, async ({ page, origin }) => {
	const api = seed(), mix = api.playlists.get('mix')!;
	mix.cover = !first;
	await open(page, origin, 'mix', api);
	await expect(page.getByRole('region', { name: 'Recommended' })).toBeVisible();
	let down = false;
	await page.route('**/v1/me/playlists**', (route) => down ? cut(route) : route.fallback());
	await routeOnce(page, '**/v1/me/playlists/mix/cover', async (route) => {
		down = offline;
		await api.handle({ request: () => route.request(), fulfill: () => cut(route) } as unknown as Route);
	});
	let dialog = await editDetails(page);
	await dialog.locator('input[type=file]').setInputFiles(photo);
	await page.getByRole('button', { name: 'Use photo' }).click();
	const known = offline ? page.getByText('We couldn’t check whether the cover was saved.').waitFor() : page.waitForResponse((response) => response.url().endsWith('/v1/me/playlists'));
	await dialog.getByRole('button', { name: 'Save' }).click();
	await known;
	expect(mix.version).toBe(1);

	const other = await page.context().newPage();
	await open(other, origin, 'mix', api);
	const theirs = await editDetails(other);
	await theirs.getByRole('button', { name: 'Remove photo' }).click();
	await theirs.getByRole('button', { name: 'Save' }).click();
	await expect.poll(() => mix.cover).toBe(false);

	down = false;
	if (offline) await page.getByRole('main').getByRole('button', { name: 'Try again' }).click();
	dialog = await editDetails(page);
	await dialog.getByLabel('Name').fill('Morning run');
	await dialog.getByRole('button', { name: 'Save' }).click();
	await expect.poll(() => mix.name).toBe('Morning run');
	await page.waitForLoadState('networkidle');
	expect(api.calls.filter((call) => !call.startsWith('GET'))).toEqual(['PUT /v1/me/playlists/mix/cover', 'DELETE /v1/me/playlists/mix/cover', 'PATCH /v1/me/playlists/mix']);
	expect(mix.cover).toBe(false);
});

test('a rename does not bring back a description that was saved without an answer and then changed in another tab', async ({ page, origin }) => {
	const api = await open(page, origin, 'mix'), mix = api.playlists.get('mix')!;
	await expect(page.getByRole('region', { name: 'Recommended' })).toBeVisible();
	let down = false;
	await page.route('**/v1/me/playlists**', (route) => {
		if (down) return cut(route);
		if (route.request().method() !== 'PATCH' || mix.description === 'Mine.') return route.fallback();
		down = true;
		return api.handle({ request: () => route.request(), fulfill: () => cut(route) } as unknown as Route);
	});
	let dialog = await editDetails(page);
	await dialog.getByLabel('Description').fill('Mine.');
	await dialog.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByText('We couldn’t check whether that change was saved.')).toBeVisible();
	expect(mix.description).toBe('Mine.');

	const other = await page.context().newPage();
	await open(other, origin, 'mix', api);
	const theirs = await editDetails(other);
	await theirs.getByLabel('Description').fill('Newer.');
	await theirs.getByRole('button', { name: 'Save' }).click();
	await expect.poll(() => mix.description).toBe('Newer.');

	await page.unroute('**/v1/me/playlists**');
	await installPlaylistMocks(page, api);
	await page.getByRole('main').getByRole('button', { name: 'Try again' }).click();
	dialog = await editDetails(page);
	await dialog.getByLabel('Name').fill('Morning run');
	await dialog.getByRole('button', { name: 'Save' }).click();
	await expect.poll(() => mix.name).toBe('Morning run');
	await page.waitForLoadState('networkidle');
	expect(mix.description).toBe('Newer.');
	await expect(page.locator('header.collection').getByText('Newer.')).toBeVisible();
});

for (const what of ['description', 'photo']) test(`a rename does not undo the ${what} of another tab after an outage in which ${what === 'photo' ? 'removing the photo' : 'another one'} was never sent`, async ({ page, origin }) => {
	const api = seed(), mix = api.playlists.get('mix')!, isPhoto = what === 'photo';
	mix.cover = true;
	await open(page, origin, 'mix', api);
	await expect(page.getByRole('region', { name: 'Recommended' })).toBeVisible();
	let down = true;
	await page.route('**/v1/me/playlists**', (route) => down ? cut(route) : route.fallback());
	let dialog = await editDetails(page);
	if (isPhoto) await dialog.getByRole('button', { name: 'Remove photo' }).click();
	else await dialog.getByLabel('Description').fill('Mine.');
	await dialog.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByText(isPhoto ? 'We couldn’t save the cover.' : 'We couldn’t save that change.')).toBeVisible();

	const other = await page.context().newPage();
	await open(other, origin, 'mix', api);
	const theirs = await editDetails(other);
	if (isPhoto) {
		await theirs.locator('input[type=file]').setInputFiles(photo);
		await other.getByRole('button', { name: 'Use photo' }).click();
	} else await theirs.getByLabel('Description').fill('Newer.');
	await theirs.getByRole('button', { name: 'Save' }).click();
	await expect.poll(() => isPhoto ? mix.version : mix.description).toBe(isPhoto ? 1 : 'Newer.');

	down = false;
	await page.getByRole('main').getByRole('button', { name: 'Try again' }).click();
	dialog = await editDetails(page);
	await dialog.getByLabel('Name').fill('Morning run');
	await dialog.getByRole('button', { name: 'Save' }).click();
	await expect.poll(() => mix.name).toBe('Morning run');
	await page.waitForLoadState('networkidle');
	expect(api.calls.filter((call) => !call.startsWith('GET'))).toEqual([isPhoto ? 'PUT /v1/me/playlists/mix/cover' : 'PATCH /v1/me/playlists/mix', 'PATCH /v1/me/playlists/mix']);
	expect(mix).toMatchObject({ name: 'Morning run', description: isPhoto ? 'Slow roads and neon.' : 'Newer.', cover: true });
});

test('Cancel keeps a photo whose save failed behind the open dialog', async ({ page, origin }) => {
	await open(page, origin, 'mix');
	let fail = () => {};
	await page.route('**/v1/me/playlists/mix/cover', (route) => { fail = () => void cut(route); });
	let dialog = await editDetails(page);
	await dialog.locator('input[type=file]').setInputFiles(photo);
	await page.getByRole('button', { name: 'Use photo' }).click();
	const sent = page.waitForRequest((request) => request.url().endsWith('/cover'));
	await dialog.getByRole('button', { name: 'Save' }).click();
	await sent;
	dialog = await editDetails(page);
	await expect(dialog.getByRole('button', { name: 'Remove photo' })).toHaveCount(0);
	fail();
	await expect(page.getByText('We couldn’t check whether the cover was saved.')).toBeAttached();
	await dialog.getByRole('button', { name: 'Cancel' }).click();
	dialog = await editDetails(page);
	await expect(dialog.locator('.tile img')).toHaveAttribute('src', /^blob:/);
});

test('Delete asks first, then removes the playlist and leaves its page', async ({ page, origin }) => {
	const api = await open(page, origin, 'mix');
	await page.getByRole('button', { name: 'More options', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Delete' }).click();
	await page.getByRole('dialog').getByRole('button', { name: 'Cancel' }).click();
	expect(api.playlists.has('mix')).toBe(true);
	await page.getByRole('button', { name: 'More options', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Delete' }).click();
	await page.getByRole('dialog').getByRole('button', { name: 'Delete' }).click();
	await expect.poll(() => went(page)).toBe('/library');
	await expect.poll(() => api.playlists.has('mix')).toBe(false);
});

test('Duplicate, Make public, Copy link and Add to folder work from the menu', async ({ page, origin, context }) => {
	await context.grantPermissions(['clipboard-read', 'clipboard-write']);
	const api = await open(page, origin, 'mix');
	const more = () => page.getByRole('button', { name: 'More options', exact: true }).click();
	await more();
	await expect(page.getByRole('menuitem', { name: /Make public/ })).toContainText('Private now');
	await page.getByRole('menuitem', { name: /Make public/ }).click();
	await expect.poll(() => api.playlists.get('mix')!.is_public).toBe(true);
	await expect(page.getByText('Public', { exact: true })).toBeVisible();
	await more();
	await expect(page.getByRole('menuitem', { name: /Make private/ })).toContainText('Public now');
	await page.getByRole('menuitem', { name: 'Copy link' }).click();
	expect(await page.evaluate(() => navigator.clipboard.readText())).toMatch(/\/playlist\/mix$/);
	await more();
	await page.getByRole('menuitem', { name: 'Add to folder' }).click();
	await page.getByRole('menuitem', { name: 'Workouts' }).click();
	await expect.poll(() => api.playlists.get('mix')!.folder_id).toBe('f1');
	await more();
	await page.getByRole('menuitem', { name: 'Duplicate' }).click();
	await expect.poll(() => [...api.playlists.values()].some((row) => row.name === 'Late night drive (copy)' && !row.is_public)).toBe(true);
});

test('a page that was open before another device changed the order does not undo that', async ({ page, origin }) => {
	const api = await open(page, origin, 'mix');
	const list = page.getByRole('list', { name: 'Late night drive tracks' });
	const grips = list.getByRole('button', { name: /^Reorder / });
	await expect(grips).toHaveCount(6);
	const theirs = [...mixed].reverse();
	api.playlists.get('mix')!.track_mbids = theirs;
	await grips.nth(0).focus();
	await page.keyboard.press('Alt+ArrowDown');
	await expect(page.getByText('We couldn’t save the new order.')).toBeVisible();
	await expect(list.getByRole('listitem').nth(5)).toContainText('Northern Drift');
	expect(api.playlists.get('mix')!.track_mbids).toEqual(theirs);
	await grips.nth(5).focus();
	await page.keyboard.press('Alt+ArrowUp');
	await expect.poll(() => api.playlists.get('mix')!.track_mbids).toEqual([...theirs.slice(0, 4), theirs[5], theirs[4]]);
});

for (const addBack of [false, true]) test(`moving a song after ${addBack ? 're-adding a removed song' : 'a duplicate add'} keeps the order in sync`, async ({ page, origin }) => {
	const api = await open(page, origin, 'mix');
	const mix = api.playlists.get('mix')!, grips = page.locator('.grip');
	await page.getByRole('button', { name: 'More options for Northern Drift', exact: true }).click();
	mix.track_mbids = addBack ? mixed.slice(1) : [mixed[1]!, mixed[0]!, ...mixed.slice(2)];
	await page.getByRole('menuitem', { name: 'Add to playlist' }).click();
	await page.getByRole('menuitemcheckbox', { name: /Late night drive/ }).click();
	await expect(page.getByText(/(Added to|Already in) Late night drive/)).toBeVisible();
	if (addBack) {
		expect(mix.track_mbids).toEqual([...mixed.slice(1), mixed[0]]);
		await expect(grips.last()).toHaveAccessibleName(/Northern Drift/);
	} else mix.track_mbids = mixed.slice();
	const put = page.waitForResponse((response) => response.request().method() === 'PUT');
	await grips.nth(addBack ? 5 : 3).press('Alt+ArrowUp');
	const code = (await put).status();
	if (addBack) {
		expect(code).toBe(204);
		expect(mix.track_mbids).toEqual([...mixed.slice(1, 5), mixed[0], mixed[5]]);
	} else {
		expect(code).toBe(409);
		expect(mix.track_mbids.slice(0, 2)).toEqual(mixed.slice(0, 2));
	}
});

test('rows reorder from the keyboard and by dragging, and the new order is saved', async ({ page, origin }) => {
	const api = await open(page, origin, 'mix');
	const list = page.getByRole('list', { name: 'Late night drive tracks' });
	const grips = list.getByRole('button', { name: /^Reorder / });
	await grips.nth(0).focus();
	await page.keyboard.press('Alt+ArrowDown');
	await expect(page.getByRole('status').filter({ hasText: 'Moved Northern Drift to position 2 of 6' })).toBeAttached();
	await expect.poll(() => api.playlists.get('mix')!.track_mbids.slice(0, 2)).toEqual([mixed[1], mixed[0]]);
	await expect(list.getByRole('listitem').nth(1)).toContainText('Northern Drift');
	await expect(grips.nth(1)).toBeFocused();
	const from = (await grips.nth(4).boundingBox())!, to = (await list.getByRole('listitem').nth(0).boundingBox())!;
	await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
	await page.mouse.down();
	await page.mouse.move(from.x + 10, to.y + 4, { steps: 6 });
	await page.mouse.up();
	await expect.poll(() => api.playlists.get('mix')!.track_mbids[0]).toBe(mixed[4]);
});

test('a drag ends when an earlier edit fails and the list loads again', async ({ page, origin }) => {
	await page.setViewportSize({ width: 390, height: 500 });
	await open(page, origin, 'mix');
	const list = page.getByRole('list', { name: 'Late night drive tracks' });
	let goOffline = () => {};
	const offline = new Promise<void>((resolve) => (goOffline = resolve));
	await page.route('**/v1/me/playlists/mix/tracks/*', async (route) => {
		await offline;
		await route.abort('internetdisconnected');
	});
	await list.getByRole('button', { name: 'More options for Northern Drift', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Remove from this playlist' }).click();
	await expect(list.getByRole('listitem')).toHaveCount(5);
	const grip = (await list.getByRole('button', { name: /^Reorder / }).first().boundingBox())!;
	await page.mouse.move(grip.x + 8, grip.y + 8);
	await page.mouse.down();
	await page.mouse.move(grip.x + 8, 495, { steps: 4 });
	await expect(page.locator('html')).toHaveAttribute('data-row-dragging');
	goOffline();
	await expect(page.getByText('We couldn’t check whether that song was removed.')).toBeVisible();
	await expect(list.getByRole('listitem')).toHaveCount(6);
	await expect(page.locator('html')).not.toHaveAttribute('data-row-dragging');
	const scrolled = await page.evaluate(async () => {
		scrollTo({ top: 0, behavior: 'instant' });
		for (let frame = 0; frame < 10; frame++) await new Promise(requestAnimationFrame);
		return scrollY;
	});
	expect(scrolled).toBe(0);
	await page.mouse.up();
});

test('Recommended songs add to the playlist and refresh', async ({ page, origin }) => {
	const api = await open(page, origin, 'mix');
	const sent = (method: string, route: string) => api.calls.filter((call) => call === `${method} /v1/me/playlists/mix/${route}`).length;
	const mbidOf = (title: string) => tracks.find((track) => track.title === title)!.mbid;
	const rows = page.getByRole('list', { name: 'Late night drive tracks' }).getByRole('listitem');
	const block = page.getByRole('region', { name: 'Recommended' });
	const offered = block.locator('.title');
	await expect(block.getByText('Based on what’s in this playlist')).toBeVisible();
	const [added, next, ...rest] = await offered.allTextContents() as [string, string, ...string[]];
	await block.getByRole('button', { name: `Add ${added} to this playlist` }).click();
	await expect(offered).toHaveText([next, ...rest]);
	await expect(rows).toHaveCount(7);
	await expect(rows.last()).toContainText(added);
	// The songs still on offer stay where they are, so the next press cannot hit another one.
	await expect.poll(() => api.calls.filter((call) => call === 'GET /v1/me/playlists/mix').length).toBe(2);
	expect(sent('GET', 'recommendations')).toBe(1);
	const stored = api.playlists.get('mix')!.track_mbids;
	expect(stored).toEqual([...mixed, mbidOf(added)]);
	// The next song joins the playlist on another device, so only a new read takes it off this page.
	stored.push(mbidOf(next));
	await block.getByRole('button', { name: 'Refresh recommended songs' }).click();
	await expect(offered).toHaveText(rest);
	expect(sent('GET', 'recommendations')).toBe(2);
	expect(sent('POST', 'tracks')).toBe(1);
});

for (const [answer, ending] of [['a confirmed', 7], ['a failed', 6]] as const)
	test(`the playlist stays on screen while it is read back after ${answer} add`, async ({ page, origin }) => {
		await open(page, origin, 'mix');
		const rows = page.getByRole('list', { name: 'Late night drive tracks' }).getByRole('listitem');
		const add = page.getByRole('region', { name: 'Recommended' }).getByRole('button', { name: /^Add .* to this playlist$/ });
		await expect(add.first()).toBeVisible();
		const offered = await add.count();
		let release = () => {}, asked = false;
		const held = new Promise<void>((done) => (release = done));
		await page.route('**/v1/me/playlists/mix?positions=0', async (route) => { asked = true; await held; await route.fallback(); });
		if (ending === 6) await page.route('**/v1/me/playlists/mix/tracks', (route) => route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Busy', retryable: true } }));
		await add.first().click();
		await expect.poll(() => asked).toBe(true);
		await expect(page.getByRole('main')).toHaveAttribute('aria-busy', 'false');
		await expect(rows).toHaveCount(7);
		await page.getByRole('button', { name: 'More options', exact: true }).click();
		release();
		// A song that was not added goes back on offer.
		await expect(rows).toHaveCount(ending);
		await expect(add).toHaveCount(ending === 6 ? offered : offered - 1);
		await expect(menu(page)).toBeVisible();
	});

for (const [answer, title] of [['arrives', tracks[1]!.title], ['is lost', 'Unavailable track']] as const)
	test(`a song from another device is not called unavailable before the answer about it ${answer}`, async ({ page, origin }) => {
		const api = await open(page, origin, 'mix'), added = tracks[1]!.mbid;
		const rows = page.getByRole('list', { name: 'Late night drive tracks' }).getByRole('listitem');
		await expect(rows).toHaveCount(6);
		api.playlists.get('mix')!.track_mbids.push(added);
		let release = () => {};
		const held = new Promise<void>((done) => (release = done));
		await page.route(`**/v1/tracks/${added}*`, async (route) => { await held; await (answer === 'arrives' ? route.fallback() : route.abort()); });
		await page.route('**/v1/me/playlists/mix/tracks', (route) => route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Busy', retryable: true } }));
		await page.getByRole('region', { name: 'Recommended' }).getByRole('button', { name: /^Add .* to this playlist$/ }).last().click();
		await expect(rows.last()).toContainText('Loading…');
		await expect(rows.filter({ hasText: 'Unavailable track' })).toHaveCount(2);
		release();
		await expect(rows.last()).toContainText(title);
		await expect(rows.filter({ hasText: 'Loading…' })).toHaveCount(0);
	});

test('Add to playlist lists the playlists with a check on those that hold the song, and searches a long list', async ({ page, origin }) => {
	const api = seed();
	for (let n = 0; n < 9; n++) api.playlists.set(`bulk${n}`, { id: `bulk${n}`, name: `Bulk ${n}`, description: '', is_public: false, folder_id: null, track_mbids: [], cover: false, version: 0, updated_at: n });
	await open(page, origin, 'mix', api);
	const list = page.getByRole('list', { name: 'Late night drive tracks' });
	await list.getByRole('button', { name: 'More options for Northern Drift', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Add to playlist' }).click();
	await expect(page.getByRole('menuitemcheckbox', { name: /Late night drive/ })).toBeVisible();
	const search = page.getByRole('searchbox', { name: 'Find a playlist' });
	await expect(search).toBeFocused();
	await expect(page.getByRole('menuitem', { name: 'New playlist' })).toBeVisible();
	await search.fill('bulk 7');
	await expect(page.getByRole('menuitem', { name: /^Bulk / })).toHaveCount(1);
	await expect(page.getByRole('menuitem', { name: 'New playlist' })).toBeVisible();
	await page.getByRole('menuitem', { name: 'Bulk 7' }).click();
	await expect.poll(() => api.playlists.get('bulk7')!.track_mbids).toEqual([mixed[0]]);
});

test('another member’s public playlist opens read-only', async ({ page, origin }) => {
	await open(page, origin, 'shared');
	await expect(page.getByRole('heading', { level: 1, name: 'Rainy day' })).toBeVisible();
	await expect(page.getByText('Public playlist')).toBeVisible();
	await expect(page.getByRole('button', { name: 'Edit details' })).toHaveCount(0);
	await expect(page.getByRole('button', { name: /^Reorder / })).toHaveCount(0);
	await expect(page.getByRole('region', { name: 'Recommended' })).toHaveCount(0);
	await page.getByRole('button', { name: 'More options', exact: true }).click();
	await expect(page.getByRole('menuitem', { name: 'Copy link' })).toBeVisible();
	await expect(page.getByRole('menuitem', { name: 'Delete' })).toHaveCount(0);
});

test('a change that may not be saved leaves the visibility unknown and shows its reference', async ({ page, origin }) => {
	const api = await open(page, origin, 'mix');
	await page.route('**/v1/me/playlists/mix', (route) => route.request().method() === 'PATCH'
		? route.fulfill({ status: 500, headers: { 'x-request-id': '0123456789abcdef' }, json: { code: 'internal', message: 'Boom', retryable: true } })
		: route.fallback());
	await page.getByRole('button', { name: 'More options', exact: true }).click();
	await page.getByRole('menuitem', { name: /Make public/ }).click();
	await expect(page.getByText('We couldn’t check whether that change was saved.')).toBeVisible();
	await expect(page.getByText('0123456789abcdef').first()).toBeVisible();
	await expect(page.getByRole('main').getByText('Visibility unknown')).toBeVisible();
	expect(api.playlists.get('mix')!.is_public).toBe(false);
});

for (const [name, viewport, touch] of [['desktop', { width: 1440, height: 900 }, false], ['foldable', { width: 820, height: 1000 }, false], ['phone', { width: 390, height: 844 }, true]] as const) {
	test(`screenshot ${name}`, async ({ browser, origin }) => {
		test.skip(!shotDir, 'set SHOT_DIR to write screenshots');
		await mkdir(shotDir!, { recursive: true });
		const context = await browser.newContext({ viewport, hasTouch: touch, isMobile: touch, colorScheme: 'dark', reducedMotion: 'reduce' });
		const page = await context.newPage();
		const settle = () => page.evaluate(async () => {
			await document.fonts.ready;
			await Promise.all([...document.images].map((img) => img.decode().catch(() => undefined)));
		});
		const shoot = async (file: string, full = true) => {
			await settle();
			await page.mouse.move(0, 0);
			await page.screenshot({ path: `${shotDir}/web-${file}-${name}.png`, fullPage: full });
		};
		const api = seed();
		api.playlists.get('mix')!.cover = true;
		await open(page, origin, 'mix', api);
		await expect(page.getByRole('list', { name: 'Late night drive tracks' }).getByRole('listitem').first()).toBeVisible();
		await expect(page.getByRole('region', { name: 'Recommended' })).toBeVisible();
		await shoot('playlist');
		await page.getByRole('button', { name: 'More options', exact: true }).click();
		await expect(page.getByRole('menuitem', { name: 'Duplicate' })).toBeVisible();
		await page.waitForTimeout(300);
		await shoot('playlist-menu', false);
		await page.keyboard.press('Escape');
		await page.getByRole('button', { name: 'Edit details' }).first().click();
		await shoot('playlist-edit', false);
		await page.getByRole('dialog').locator('input[type=file]').setInputFiles(photo);
		await expect(page.getByRole('dialog').getByRole('button', { name: 'Use photo' })).toBeEnabled();
		await shoot('playlist-crop', false);
		await page.keyboard.press('Escape');
		await open(page, origin, 'empty', api);
		await expect(page.getByRole('link', { name: 'Find songs' })).toBeVisible();
		await shoot('playlist-empty');
		await context.close();
	});
}

test('re-adding a removed recording reads the new edition in the open playlist', async ({ page, origin }) => {
	const api = seed(), song = tracks[0]!, oldRelease = tracks[3]!.release_mbid;
	const detail = api.detail;
	api.detail = (row) => ({
		...detail(row),
		entries: row.track_mbids.map((id, index) => ({
			id, track_mbid: id, place: null,
			release_mbid: id === song.mbid ? (index === 0 ? oldRelease : song.release_mbid) : null
		}))
	});
	await installCatalogueMocks(page);
	await installPlaylistMocks(page, api);
	await page.route(`**/v1/tracks/${song.mbid}?*`, (route) => {
		const release = new URL(route.request().url()).searchParams.get('release');
		return route.fulfill({ json: { ...song, release_mbid: release, title: release === oldRelease ? 'Old edition' : 'New edition' } });
	});
	await page.goto(`${origin}/playlist/mix`);
	const list = page.getByRole('list', { name: 'Late night drive tracks' });
	await list.getByRole('button', { name: 'More options for Old edition' }).click();
	await page.getByRole('menuitem', { name: 'Remove from this playlist' }).click();
	await expect.poll(() => api.playlists.get('mix')!.track_mbids).toEqual(mixed.slice(1));
	await page.getByRole('button', { name: 'Refresh recommended songs' }).click();
	await page.getByRole('button', { name: `Add ${song.title} to this playlist` }).click();
	await expect(list.getByRole('button', { name: 'Play New edition' })).toBeVisible();
	await expect(list.getByText('Old edition')).toHaveCount(0);
});
