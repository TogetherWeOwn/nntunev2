import { expect, test, type Page, type Route } from '@playwright/test';
import { daylist } from './fixtures/catalogue-mocks.js';
import { installHomeMocks } from './fixtures/home-mocks.js';
import { installPlaylistMocks } from './fixtures/playlist-mocks.js';

const says = (page: Page) => page.evaluate(() => {
	const shown = [...document.querySelectorAll<HTMLElement>('main .saved, [data-testid="toast"]')].filter((node) => node.checkVisibility());
	return shown.map((node) => node.innerText.replace(/\s+/g, ' ').trim());
});

const saveButton = (page: Page) => page.getByRole('button', { name: 'Save as playlist' }), view = (page: Page) => page.getByRole('link', { name: 'View playlist' });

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

	const states = await page.evaluateHandle(() => {
		const all: string[] = [], look = () => {
			const shown = [...document.querySelectorAll<HTMLElement>('main .saved, [data-testid="toast"], main button[aria-label^="Save"]')].filter((node) => node.checkVisibility());
			const state = shown.map((node) => node.getAttribute('aria-label') ?? `${node.innerText.replace(/\s+/g, ' ').trim()} ${node.querySelector('a')?.getAttribute('href')}`).join(', ');
			if (all.at(-1) !== state) all.push(state);
		};
		look();
		new MutationObserver(look).observe(document, { subtree: true, childList: true, characterData: true, attributes: true });
		return all;
	});
	single = checked ? 'works' : 'is cut';
	arrive();
	await expect.poll(() => asked).toEqual(['works', 'is cut', 'is held', single]);
	await page.waitForTimeout(1000);
	expect(await states.jsonValue()).toEqual(['Saved as a playlist, Saved View playlist /playlist/p2']);
	expect([...api.playlists.values()].map(({ id, track_mbids }) => [id, track_mbids])).toEqual([['p2', daylist.tracks.map(({ mbid }) => mbid)]]);
});
