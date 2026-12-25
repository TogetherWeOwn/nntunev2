import { expect, test, type Page, type Route } from '@playwright/test';
import { daylist } from './fixtures/catalogue-mocks.js';
import { installHomeMocks } from './fixtures/home-mocks.js';
import { installPlaylistMocks } from './fixtures/playlist-mocks.js';

const says = (page: Page) => page.evaluate(() => {
	const shown = [...document.querySelectorAll<HTMLElement>('main .saved, [data-testid="toast"]')].filter((node) => node.checkVisibility());
	return shown.map((node) => node.innerText.replace(/\s+/g, ' ').trim());
});

const saveButton = (page: Page) => page.getByRole('button', { name: 'Save as playlist' }), view = (page: Page) => page.getByRole('link', { name: 'View playlist' });

/** Every state of the Save button, "Saved" with its link, and the messages, from now on. */
const record = (page: Page) => page.evaluateHandle(() => {
	const all: string[] = [], look = () => {
		const shown = [...document.querySelectorAll<HTMLElement>('main .saved, [data-testid="toast"], main button[aria-label^="Save"]')].filter((node) => node.checkVisibility());
		const state = shown.map((node) => node.getAttribute('aria-label') ?? `${node.innerText.replace(/\s+/g, ' ').trim()} ${node.querySelector('a')?.getAttribute('href')}`).join(', ');
		if (all.at(-1) !== state) all.push(state);
	};
	look();
	new MutationObserver(look).observe(document, { subtree: true, childList: true, characterData: true, attributes: true });
	return all;
});

/** Saved, opened, back, and reloaded while no list can be read. Then Save loses its answer, so the page says that it failed. Forward is the playlist. */
async function failedSave(page: Page) {
	await installHomeMocks(page);
	const api = await installPlaylistMocks(page);
	await page.goto('/daylist');
	await saveButton(page).click();
	await view(page).click();
	await expect(page).toHaveURL(/\/playlist\/p1$/);
	await page.goBack();
	await expect(view(page)).toBeVisible();
	const network = { post: false };
	await page.route((url) => url.pathname === '/v1/me/playlists', async (route) => {
		if (route.request().method() === 'POST') {
			if (network.post) return route.fallback();
			await api.handle({ request: () => route.request(), fulfill: async () => {} } as unknown as Route);
		}
		await route.abort();
	});
	await page.reload();
	await saveButton(page).click();
	await expect.poll(() => says(page)).toEqual(['We couldn’t make that playlist.']);
	return { api, network };
}

test('Save as playlist keeps the edition and copy each song plays', async ({ page }) => {
	await installHomeMocks(page);
	await installPlaylistMocks(page);
	const played = daylist.tracks.map((track) => ({ ...track, track_id: track.mbid.replace(/^./, '9') }));
	await page.route((url) => url.pathname === '/v1/me/daylist', (route) => route.fulfill({ json: { ...daylist, tracks: played } }));
	await page.goto('/daylist');
	const [save] = await Promise.all([page.waitForRequest((request) => request.method() === 'POST' && new URL(request.url()).pathname === '/v1/me/playlists'), saveButton(page).click()]);
	expect(save.postDataJSON().tracks).toEqual(played.map(({ mbid, track_id, release_mbid }) => ({ track_mbid: mbid, track_id, ...(release_mbid && { release_mbid }) })));
	await expect(view(page)).toBeVisible();
});

test('a save that could not be checked no longer says it failed once its playlist is opened from the history', async ({ page }) => {
	const { api } = await failedSave(page);
	await page.goForward();
	await expect(page).toHaveURL(/\/playlist\/p1$/);
	await expect(page.getByRole('heading', { level: 1, name: /^Wednesday morning, / })).toBeVisible();
	await page.goBack();
	await expect(view(page)).toHaveAttribute('href', '/playlist/p1');
	expect(await says(page)).toEqual(['Saved View playlist']);
	expect(api.playlists.size).toBe(1);
});

for (const checked of [true, false]) test(`a playlist deleted elsewhere while it is opened can be saved again at once when it ${checked ? 'can' : 'cannot'} be read on its own`, async ({ page }) => {
	const { api, network } = await failedSave(page);
	const asked: string[] = [];
	let arrive = () => {}, first = true;
	const held = new Promise<void>((done) => (arrive = done));
	await page.route((url) => url.pathname === '/v1/me/playlists/p1', async (route) => {
		asked.push(route.request().method());
		if (first) {
			first = false;
			const json = api.detail(api.playlists.get('p1')!);
			await held;
			return route.fulfill({ json });
		}
		return checked ? route.fallback() : route.abort();
	});
	await page.goForward();
	await expect.poll(() => asked).toEqual(['GET']);
	api.playlists.delete('p1');
	arrive();
	await expect(page.getByRole('heading', { level: 1, name: /^Wednesday morning, / })).toBeVisible();
	await page.goBack();
	await expect(saveButton(page)).toBeVisible();
	await expect.poll(() => asked).toEqual(['GET', 'GET']);
	await page.waitForTimeout(1000);
	expect(await says(page)).toEqual([]);
	await expect(saveButton(page)).toBeVisible();
	expect(asked).toHaveLength(2);

	network.post = true;
	await saveButton(page).click();
	await expect(view(page)).toHaveAttribute('href', /^\/playlist\/p[^1]/);
	expect(await says(page)).toEqual(['Saved View playlist']);
	expect([...api.playlists.values()].map(({ track_mbids }) => track_mbids)).toEqual([daylist.tracks.map(({ mbid }) => mbid)]);
});

for (const checked of [true, false]) test(`a newer save stays when the read of an earlier failed one arrives late and the old playlist ${checked ? 'can' : 'cannot'} be read again`, async ({ page }) => {
	const { api, network } = await failedSave(page);
	let single: 'works' | 'is held' | 'is cut' = 'works', arrive = () => {};
	const asked: string[] = [];
	await page.route((url) => url.pathname === '/v1/me/playlists/p1', async (route) => {
		asked.push(single);
		if (single === 'is cut') return route.abort();
		if (single === 'works') return route.fallback();
		const json = api.detail(api.playlists.get('p1')!);
		await new Promise<void>((done) => (arrive = done));
		await route.fulfill({ json });
	});
	await page.goForward();
	await expect(page.getByRole('heading', { level: 1, name: /^Wednesday morning, / })).toBeVisible();
	single = 'is cut';
	await page.goBack();
	await expect.poll(() => asked).toEqual(['works', 'is cut']);

	single = 'is held';
	await saveButton(page).click();
	await expect.poll(() => asked).toHaveLength(3);
	api.playlists.delete('p1');
	network.post = true;
	await saveButton(page).click();
	await expect(view(page)).toHaveAttribute('href', '/playlist/p2');

	const states = await record(page);
	single = checked ? 'works' : 'is cut';
	arrive();
	await expect.poll(() => asked).toEqual(['works', 'is cut', 'is held', single]);
	await page.waitForTimeout(1000);
	expect(await states.jsonValue()).toEqual(['Saved as a playlist, Saved View playlist /playlist/p2']);
	expect([...api.playlists.values()].map(({ id, track_mbids }) => [id, track_mbids])).toEqual([['p2', daylist.tracks.map(({ mbid }) => mbid)]]);
});

/** Two saves at once. The first is held on its way to the server or back, and p1 is deleted once it is made. Then the first one is let go. */
async function twoSaves(page: Page, held: 'request' | 'answer') {
	await installHomeMocks(page);
	const api = await installPlaylistMocks(page), network = { cut: [] as string[], lost: false };
	let posts = 0, arrive = () => {};
	const gate = new Promise<void>((done) => (arrive = done));
	await page.route((url) => url.pathname === '/v1/me/playlists', async (route) => {
		if (route.request().method() !== 'POST') return network.lost ? route.abort() : route.fallback();
		if (posts++) return route.fallback();
		if (held === 'request') await gate;
		let answer: Parameters<Route['fulfill']>[0];
		await api.handle({ request: () => route.request(), fulfill: async (reply: typeof answer) => void (answer = reply) } as unknown as Route);
		if (held === 'answer') await gate;
		await (network.lost ? route.abort() : route.fulfill(answer));
	});
	await page.route((url) => /^\/v1\/me\/playlists\/p\d$/.test(url.pathname), (route) => (network.cut.some((id) => new URL(route.request().url()).pathname.endsWith(id)) ? route.abort() : route.fallback()));
	await page.goto('/daylist');
	await saveButton(page).click();
	await expect.poll(() => posts).toBe(1);
	if (held === 'answer') {
		await expect.poll(() => api.playlists.size).toBe(1);
		api.playlists.delete('p1');
	}
	await saveButton(page).click();
	await expect(view(page)).toBeVisible();
	if (held === 'request') api.playlists.delete('p1');
	return { api, network, arrive, states: await record(page) };
}
/** To the library and back inside the app. */
async function visit(page: Page) {
	await page.locator('a[href="/library"]:visible').first().click();
	await expect(page).toHaveURL(/\/library$/);
	await page.goBack();
	await expect(page.locator('main.daylist')).toHaveAttribute('aria-busy', 'false');
}
const UNSURE = 'We couldn’t check whether that playlist was saved.';
const saved = (id: string) => `Saved as a playlist, Saved View playlist /playlist/${id}`;

for (const [held, first] of [['request', ['p1']], ['answer', []]] as const) test(`Saved links to the stored one of two playlists when the ${held} of the first save arrives last`, async ({ page }) => {
	const { api, arrive, states } = await twoSaves(page, held);
	arrive();
	await expect(view(page)).toHaveAttribute('href', '/playlist/p2');
	await page.waitForTimeout(1000);
	expect(await states.jsonValue()).toEqual([...first, 'p2'].map(saved));
	expect([...api.playlists.values()].map(({ id, track_mbids }) => [id, track_mbids])).toEqual([['p2', daylist.tracks.map(({ mbid }) => mbid)]]);
	await view(page).click();
	await expect(page.getByRole('heading', { level: 1, name: /^Wednesday morning, / })).toBeVisible();
	await page.goBack();
	await expect(view(page)).toHaveAttribute('href', '/playlist/p2');
});

test('Save is offered while neither of two playlists can be read, and the next visit finds the stored one', async ({ page }) => {
	const { network, arrive, states } = await twoSaves(page, 'request');
	network.cut = ['p1', 'p2'];
	arrive();
	await expect(saveButton(page)).toBeVisible();
	await page.waitForTimeout(1000);
	expect(await states.jsonValue()).toEqual([saved('p1'), 'Save as playlist']);
	network.cut = [];
	await visit(page);
	await expect(view(page)).toHaveAttribute('href', '/playlist/p2');
});

for (const how of ['one of two is gone and the other cannot be read', 'the answer to the first save, the list and the read of the shown one are lost']) for (const there of [true, false]) for (const then of ['visit', 'save']) {
	test(`Save is offered when ${how}, and a ${then} then ${there ? 'finds the stored one' : 'claims nothing that is not stored'}`, async ({ page }) => {
		const lost = how.startsWith('the answer'), { api, network, arrive, states } = await twoSaves(page, lost ? 'request' : 'answer');
		Object.assign(network, { cut: [lost ? 'p1' : 'p2'], lost });
		if (!lost && !there) api.playlists.delete('p2');
		arrive();
		await expect(saveButton(page)).toBeVisible();
		if (lost) await expect.poll(() => says(page)).toEqual([UNSURE]);
		if (lost && !there) api.playlists.delete('p2');
		await page.waitForTimeout(1000);
		const all = await states.jsonValue() as string[];
		expect(all[0]).toBe(saved(lost ? 'p1' : 'p2'));
		expect(all.slice(1).filter((state) => !state.startsWith('Save as playlist'))).toEqual([]);
		expect(await says(page)).toEqual(lost ? [UNSURE] : []);

		if (then === 'visit') {
			Object.assign(network, { cut: [], lost: false });
			await visit(page);
			await (there ? expect(view(page)).toHaveAttribute('href', '/playlist/p2') : expect(saveButton(page)).toBeVisible());
			await page.waitForTimeout(500);
			if (there) expect(await says(page)).toEqual(['Saved View playlist']);
		}
		if (await saveButton(page).isVisible()) await saveButton(page).click();
		await expect(view(page)).toHaveAttribute('href', there ? '/playlist/p2' : '/playlist/p3');
		expect(await says(page)).toEqual(['Saved View playlist']);
		expect([...api.playlists.values()].map(({ track_mbids }) => track_mbids)).toEqual([daylist.tracks.map(({ mbid }) => mbid)]);
	});
}

test('a late answer brings no deleted playlist back once the next one is seen to be gone', async ({ page }) => {
	const { api, arrive } = await twoSaves(page, 'answer');
	api.playlists.delete('p2');
	await view(page).click();
	await expect(page.getByRole('heading', { level: 1, name: 'We couldn’t find that playlist' })).toBeVisible();
	await page.goBack();
	await expect(saveButton(page)).toBeVisible();
	const states = await record(page);
	arrive();
	await page.waitForTimeout(1500);
	expect(await states.jsonValue()).toEqual(['Save as playlist']);
	await saveButton(page).click();
	await expect(view(page)).toHaveAttribute('href', '/playlist/p3');
});
