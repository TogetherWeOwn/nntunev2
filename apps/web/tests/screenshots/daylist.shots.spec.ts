import AxeBuilder from '@axe-core/playwright';
import { expect, test as base, type Page, type Route } from '@playwright/test';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { mkdir } from 'node:fs/promises';
import { AUTH_GENERATION_KEY, AUTH_LOCK } from '../../src/lib/auth-fence.js';
import { daylist, emptyDaylist, installCatalogueMocks } from '../fixtures/catalogue-mocks.js';
import { installPlaylistMocks } from '../fixtures/playlist-mocks.js';
import { withIsolatedViteFixture } from '../vite-fixture.helpers.js';

const webRoot = decodeURIComponent(new URL('../../', import.meta.url).pathname);
const shotDir = process.env['SHOT_DIR'];
const test = base.extend<object, { origin: string }>({
	origin: [async ({}, use) => {
		await withIsolatedViteFixture({
			configFile: false,
			mode: 'browser-fixtures',
			root: `${webRoot}tests/fixtures/daylist/`,
			publicDir: `${webRoot}static`,
			resolve: { alias: {
				'#lib': `${webRoot}src/lib`,
				'$app/state': `${webRoot}tests/fixtures/daylist/state.ts`,
				'$app/navigation': `${webRoot}tests/fixtures/daylist/navigation.ts`,
				'$app/env/public': `${webRoot}tests/fixtures/library-public-env.ts`
			} },
			plugins: [svelte({ configFile: false, compilerOptions: { runes: true } })],
			server: { host: '127.0.0.1', port: 0, fs: { allow: [webRoot] } }
		}, use);
	}, { scope: 'worker' }]
});

const failure = (status: number) => ({ status, headers: { 'x-request-id': '0123456789abcdef' }, json: { code: 'x', message: 'x', retryable: false } });

async function open(page: Page, origin: string, reply?: object | number) {
	await installCatalogueMocks(page);
	const api = await installPlaylistMocks(page);
	if (typeof reply === 'number') await page.route('**/v1/me/daylist**', (route) => route.fulfill(failure(reply)));
	else if (reply) await page.route('**/v1/me/daylist**', (route) => route.fulfill({ json: reply }));
	await page.goto(origin);
	return api;
}

const settle = (page: Page) => page.evaluate(async () => {
	await document.fonts.ready;
	await Promise.all([...document.images].map((img) => img.decode().catch(() => undefined)));
});

test('the Daylist asks for the local UTC offset, lists its songs and saves them as a playlist', async ({ page, origin }) => {
	await page.setViewportSize({ width: 1440, height: 900 });
	const asked = page.waitForRequest((request) => request.url().includes('/v1/me/daylist?utc_offset='));
	await open(page, origin);
	expect(new URL((await asked).url()).searchParams.get('utc_offset')).toBe(String(-new Date().getTimezoneOffset()));
	await expect(page.getByRole('heading', { level: 1, name: 'Wednesday morning' })).toBeVisible();
	await expect(page.getByText('Daylist', { exact: true })).toBeVisible();
	await expect(page.getByText(`${daylist.tracks.length} songs`)).toBeVisible();
	await expect(page.getByRole('list', { name: 'Wednesday morning songs' }).getByRole('listitem')).toHaveCount(daylist.tracks.length);
	await expect(page.getByRole('button', { name: 'Play Wednesday morning' })).toBeEnabled();
	const saved = page.waitForRequest((request) => request.method() === 'POST' && request.url().endsWith(`/v1/me/playlists?daylist=${daylist.slot}`));
	await page.getByRole('button', { name: 'Save as playlist' }).click();
	expect((await saved).postDataJSON().tracks.map(({ track_mbid }: { track_mbid: string }) => track_mbid)).toEqual(daylist.tracks.map(({ mbid }) => mbid));
	await expect(page.getByRole('status').filter({ hasText: 'Saved' })).toBeVisible();
	await expect(page.getByRole('link', { name: 'View playlist' })).toHaveAttribute('href', /^\/playlist\/p\d+$/);
	await expect(page.getByRole('button', { name: 'Save as playlist' })).toHaveCount(0);
	const { violations } = await new AxeBuilder({ page }).analyze();
	expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual([]);
});

test('a Daylist saved before a reload stays saved, and saving it again in a tab that has not heard of it makes no second playlist', async ({ page, origin }) => {
	const api = await open(page, origin);
	await page.getByRole('button', { name: 'Save as playlist' }).click();
	await expect(page.getByRole('link', { name: 'View playlist' })).toBeVisible();
	await page.reload();
	await expect(page.getByRole('button', { name: 'Saved as a playlist' })).toBeVisible();
	await expect(page.getByRole('link', { name: 'View playlist' })).toHaveAttribute('href', '/playlist/p1');
	await page.route('**/v1/me/playlists', (route) => route.fulfill(failure(503)));
	await page.reload();
	await page.getByRole('button', { name: 'Save as playlist' }).click();
	await expect(page.getByRole('link', { name: 'View playlist' })).toHaveAttribute('href', '/playlist/p1');
	expect(api.playlists.size).toBe(1);
	// The next part of the day has its own.
	await page.unroute('**/v1/me/playlists');
	await page.route('**/v1/me/daylist**', (route) => route.fulfill({ json: { ...daylist, slot: '2026-12-09-afternoon' } }));
	await page.reload();
	await page.getByRole('button', { name: 'Save as playlist' }).click();
	await expect(page.getByRole('link', { name: 'View playlist' })).toHaveAttribute('href', '/playlist/p2');
});

test('a save whose answer is lost shows as saved', async ({ page, origin }) => {
	const api = await open(page, origin);
	await page.route('**/v1/me/playlists?daylist=*', async (route) => {
		await api.handle({ request: () => route.request(), fulfill: async () => {} } as unknown as Route);
		await route.abort();
	});
	await page.getByRole('button', { name: 'Save as playlist' }).click();
	await expect(page.getByRole('link', { name: 'View playlist' })).toHaveAttribute('href', '/playlist/p1');
	expect(api.playlists.size).toBe(1);
});

/** What the page says at one moment, so that two messages count together only if both are there at once. */
const says = (page: Page) => page.evaluate(() => {
	const shown = [...document.querySelectorAll<HTMLElement>('.saved, [data-testid="toast"]')].filter((node) => node.checkVisibility());
	return shown.map((node) => node.innerText.replace(/\s+/g, ' ').trim());
});

for (const [when, failing] of [['Save is pressed again', 2], ['the library can be read again', 1]] as const) {
	test(`a save that could not be checked no longer says it failed once ${when}`, async ({ page, origin }) => {
		const api = await open(page, origin);
		await expect.poll(() => api.calls).toContain('GET /v1/me/playlists');
		let lost = true, unread = failing;
		const sent: string[] = [];
		page.on('request', (request) => { if (request.url().includes('/v1/me/playlists')) sent.push(request.method()); });
		await page.route('**/v1/me/playlists**', async (route) => {
			const post = route.request().method() === 'POST';
			if (post && lost) await api.handle({ request: () => route.request(), fulfill: async () => {} } as unknown as Route);
			if (post ? lost : unread-- > 0) return route.abort();
			await route.fallback();
		});
		await page.getByRole('button', { name: 'Save as playlist' }).click();
		if (failing === 2) {
			await expect(page.getByTestId('toast')).toBeVisible();
			await expect.poll(() => unread).toBe(0);
			expect(await says(page)).toEqual(['We couldn’t make that playlist.']);
			lost = false;
			await page.getByRole('button', { name: 'Save as playlist' }).click();
		}
		await expect(page.getByRole('link', { name: 'View playlist' })).toHaveAttribute('href', '/playlist/p1');
		if (shotDir) await page.screenshot({ path: `${shotDir}/unchecked-${failing}.png` });
		expect(await says(page)).toEqual(['Saved View playlist']);
		expect(sent).toEqual(failing === 2 ? ['POST', 'GET', 'GET', 'POST'] : ['POST', 'GET', 'GET']);
		expect(api.playlists.size).toBe(1);
	});
}

test('a save that failed says so, and goes on saying so while the Daylist is not saved', async ({ page, origin }) => {
	const api = await open(page, origin);
	await page.route('**/v1/me/playlists?daylist=*', (route) => route.abort());
	await page.getByRole('button', { name: 'Save as playlist' }).click();
	await expect(page.getByTestId('toast')).toBeVisible();
	await page.waitForTimeout(300);
	expect(await says(page)).toEqual(['We couldn’t make that playlist.']);
	await expect(page.getByRole('button', { name: 'Save as playlist' })).toBeVisible();
	expect(api.playlists.size).toBe(0);
});

test('a save answered after a newer one leaves the newer Daylist saved', async ({ page, origin }) => {
	const api = await open(page, origin);
	const held = Promise.withResolvers<void>();
	// An API from before slots does not say which Daylist a playlist came from.
	const unslotted = (row: object) => ({ ...row, daylist: undefined });
	await page.route('**/v1/me/playlists**', (route) => api.handle({ request: () => route.request(), fulfill: async ({ json, ...reply }: { json: { playlists?: object[] } }) => {
		if (route.request().url().endsWith(daylist.slot)) await held.promise;
		await route.fulfill({ ...reply, json: json.playlists ? { ...json, playlists: json.playlists.map(unslotted) } : unslotted(json) });
	} } as unknown as Route));
	await page.getByRole('button', { name: 'Save as playlist' }).click();
	await expect.poll(() => api.playlists.size).toBe(1);

	await page.route('**/v1/me/daylist**', (route) => route.fulfill({ json: { ...daylist, slot: '2026-12-09-afternoon', title: 'Wednesday afternoon' } }));
	await page.evaluate(() => {
		const later = Date.now() + 11 * 60_000;
		Date.now = () => later;
		window.dispatchEvent(new Event('focus'));
	});
	await expect(page.getByRole('heading', { level: 1, name: 'Wednesday afternoon' })).toBeVisible();
	await page.getByRole('button', { name: 'Save as playlist' }).click();
	await expect(page.getByRole('link', { name: 'View playlist' })).toHaveAttribute('href', '/playlist/p2');

	const late = page.waitForResponse((response) => response.url().endsWith(daylist.slot));
	held.resolve();
	await (await late).finished();
	await page.waitForTimeout(300);
	await expect(page.getByRole('link', { name: 'View playlist' })).toHaveAttribute('href', '/playlist/p2');
});

/** Signs in as another member from a second tab, whose Daylist has the same slot and title but other songs. */
async function changeAccount(page: Page, origin: string) {
	const next = { ...daylist, tracks: daylist.tracks.slice(0, 5).reverse() };
	await page.route('**/v1/me/daylist**', (route) => route.fulfill({ json: next }));
	const other = await page.context().newPage();
	await other.route('**/other-tab', (route) => route.fulfill({ contentType: 'text/html', body: '' }));
	await other.goto(`${origin}/other-tab`);
	await other.evaluate(([lock, key]) => navigator.locks.request(lock!, () => localStorage.setItem(key!, 'next')), [AUTH_LOCK, AUTH_GENERATION_KEY]);
	return next.tracks.map(({ mbid }) => mbid);
}

test('a sign-in in another tab replaces the Daylist, and Save saves the new one in order', async ({ page, origin }) => {
	const api = await open(page, origin);
	await page.getByRole('button', { name: 'Save as playlist' }).click();
	await expect(page.getByRole('link', { name: 'View playlist' })).toBeVisible();
	const theirs = await installPlaylistMocks(page);
	const next = await changeAccount(page, origin);
	await expect(page.getByText(`${next.length} songs`)).toBeVisible();
	await expect(page.getByRole('link', { name: 'View playlist' })).toHaveCount(0);
	await page.getByRole('button', { name: 'Save as playlist' }).click();
	await expect(page.getByRole('link', { name: 'View playlist' })).toBeVisible();
	const lists = [api, theirs].map(({ playlists }) => [...playlists.values()].map((row) => row.track_mbids));
	expect(lists).toEqual([[daylist.tracks.map(({ mbid }) => mbid)], [next]]);
});

test('Save on a Daylist from before a sign-in in another tab saves nothing', async ({ page, origin }) => {
	// The other tab's storage event has not arrived yet.
	await page.addInitScript(() => addEventListener('storage', (event) => event.stopImmediatePropagation(), true));
	const api = await open(page, origin);
	await expect(page.getByText(`${daylist.tracks.length} songs`)).toBeVisible();
	const next = await changeAccount(page, origin);
	await page.getByRole('button', { name: 'Save as playlist' }).click();
	await expect(page.getByText(`${next.length} songs`)).toBeVisible();
	expect(api.playlists.size).toBe(0);
});

test('a song menu opened after a sign-in in another tab brings the Daylist of the new listener', async ({ page, origin }) => {
	await page.addInitScript(() => addEventListener('storage', (event) => event.stopImmediatePropagation(), true));
	await open(page, origin);
	await expect(page.getByText(`${daylist.tracks.length} songs`)).toBeVisible();
	const next = await changeAccount(page, origin);
	await page.getByRole('list', { name: 'Wednesday morning songs' }).getByRole('listitem').first().click({ button: 'right' });
	await expect(page.getByText(`${next.length} songs`)).toBeVisible();
});

for (const [label, inside] of [['Go to song radio'], ['Add to playlist', 'New playlist'], ['Exclude from your taste profile'], ['Share'], ['Hide this song']] as const) {
	test(`${label} in a song menu left open since before a sign-in in another tab does nothing`, async ({ page, origin }) => {
		await page.addInitScript(() => addEventListener('storage', (event) => event.stopImmediatePropagation(), true));
		await page.route('**/v1/me/taste-exclusions', (route) => route.fulfill({ json: { items: [] } }));
		const api = await open(page, origin);
		api.playlists.set('mix', { id: 'mix', name: 'Mix', description: '', is_public: false, folder_id: null, track_mbids: [], cover: false, version: 0, updated_at: 1 });
		const song = page.getByRole('list', { name: 'Wednesday morning songs' }).getByRole('listitem').first();
		// The first menu asks for the playlists that the second one lists.
		await song.click({ button: 'right' });
		await expect.poll(() => api.calls).toContain('GET /v1/me/playlists');
		await page.keyboard.press('Escape');
		await song.click({ button: 'right' });
		await page.getByRole('menuitem', { name: label }).hover();
		if (inside) await page.getByRole('menuitem', { name: label }).click();
		const action = page.getByRole('menuitem', { name: inside ?? label });
		await expect(action).toBeVisible();
		const next = await changeAccount(page, origin);
		const sent: string[] = [];
		page.on('request', (request) => { if (request.method() !== 'GET' || request.url().includes('/v1/radio')) sent.push(`${request.method()} ${request.url()}`); });
		await action.click();
		await expect(page.getByText(`${next.length} songs`)).toBeVisible();
		expect(sent).toEqual([]);
		await expect(page.getByRole('dialog')).toHaveCount(0);
		await expect(page.locator('#nt-player-queue')).toHaveCount(0);
	});
}

for (const action of ['Save as playlist', 'Add to new playlist', 'Mix'] as const) {
	test(`a sign-in in another tab waits for ${action === 'Mix' ? 'Add to playlist' : action} to be answered`, async ({ page, origin }) => {
		const api = await open(page, origin);
		if (action === 'Mix') api.playlists.set('mix', { id: 'mix', name: 'Mix', description: '', is_public: false, folder_id: null, track_mbids: [], cover: false, version: 0, updated_at: 1 });
		let answer!: () => void;
		const held = new Promise<void>((resolve) => (answer = resolve));
		await page.route(/\/v1\/me\/playlists(\/\w+\/tracks|\?daylist=.+)?$/, async (route) => {
			if (route.request().method() === 'POST') await held;
			await route.fallback();
		});
		const sent = page.waitForRequest((request) => request.method() === 'POST' && request.url().includes('/v1/me/playlists'));
		if (action === 'Save as playlist') await page.getByRole('button', { name: action }).click();
		else {
			const song = page.getByRole('list', { name: 'Wednesday morning songs' }).getByRole('listitem').first();
			await song.click({ button: 'right' });
			if (action === 'Mix') {
				// The first menu asks for the playlists that the second one lists.
				await expect.poll(() => api.calls).toContain('GET /v1/me/playlists');
				await page.keyboard.press('Escape');
				await song.click({ button: 'right' });
				await page.getByRole('menuitem', { name: 'Add to playlist' }).click();
			}
			await page.getByRole('menuitem', { name: action }).click();
		}
		await sent;
		const free = () => page.evaluate((lock) => navigator.locks.request(lock, { ifAvailable: true }, (got) => !!got), AUTH_LOCK);
		expect(await free()).toBe(false);
		answer();
		await expect.poll(free).toBe(true);
	});
}

test('a save that gets no answer does not keep a sign-in or sign-out waiting', async ({ page, origin }) => {
	await open(page, origin);
	await page.route('**/v1/me/playlists**', (route) => (route.request().method() === 'POST' ? undefined : route.fallback()));
	const sent = page.waitForRequest((request) => request.method() === 'POST' && request.url().includes('/v1/me/playlists?daylist='));
	await page.getByRole('button', { name: 'Save as playlist' }).click();
	await sent;
	await expect.poll(() => page.evaluate((lock) => navigator.locks.request(lock, { ifAvailable: true }, (got) => !!got), AUTH_LOCK)).toBe(true);
});

test('Copy link in a Share window left open since before a sign-in in another tab copies nothing', async ({ page, origin }) => {
	await page.addInitScript(() => {
		addEventListener('storage', (event) => event.stopImmediatePropagation(), true);
		Object.defineProperty(navigator, 'clipboard', { value: { writeText: async (text: string) => { document.documentElement.dataset.copied = text; } } });
	});
	await open(page, origin);
	const share = async () => {
		await page.getByRole('list', { name: 'Wednesday morning songs' }).getByRole('listitem').first().click({ button: 'right' });
		await page.getByRole('menuitem', { name: 'Share' }).click();
		await expect(page.getByRole('button', { name: 'Copy link' })).toBeVisible();
	};
	await share();
	await changeAccount(page, origin);
	await page.getByRole('button', { name: 'Copy link' }).click();
	await expect(page.getByRole('dialog')).toHaveCount(0);
	await expect(page.locator('html')).not.toHaveAttribute('data-copied');
	await page.reload();
	await share();
	await page.getByRole('button', { name: 'Copy link' }).click();
	await expect(page.locator('html')).toHaveAttribute('data-copied', /\/s\/track\//);
});

test('a browser without Web Locks is told why, and gets no list to act on', async ({ page, origin }) => {
	await page.addInitScript(() => Object.defineProperty(Navigator.prototype, 'locks', { value: undefined }));
	const asked: string[] = [];
	page.on('request', (request) => { if (request.url().includes('/v1/me/daylist')) asked.push(request.url()); });
	await open(page, origin);
	await expect(page.getByRole('heading', { name: 'This browser can’t show your Daylist' })).toBeVisible();
	await expect(page.getByText('Web Locks')).toBeVisible();
	await expect(page.getByRole('button', { name: /^Play |Save as playlist|Try again/ })).toHaveCount(0);
	expect(asked).toEqual([]);
});

test('a browser that is slow to say who is signed in still gets the Daylist', async ({ page, origin }) => {
	await page.addInitScript(() => {
		// The first look at who is signed in gives up after 500 ms.
		const keys = caches.keys.bind(caches);
		let ready: Promise<unknown> | undefined;
		caches.keys = () => (ready ??= new Promise((resolve) => setTimeout(resolve, 900))).then(keys);
	});
	await open(page, origin);
	await page.getByRole('button', { name: 'Save as playlist' }).click();
	await expect(page.getByRole('link', { name: 'View playlist' })).toBeVisible();
});

/** The next `times` cache listings take 700 ms. The look for a sign-in under way gives up after 500 ms. */
const slowCaches = (page: Page, times: number) => page.evaluate((times) => {
	caches.keys = async () => {
		if (times-- > 0) await new Promise((resolve) => setTimeout(resolve, 700));
		return CacheStorage.prototype.keys.call(caches);
	};
}, times);
const toasts = (page: Page) => page.getByTestId('toast');
const writes = (page: Page) => {
	const sent: string[] = [];
	page.on('request', (request) => { if (request.method() === 'POST' && request.url().includes('/v1/me/playlists')) sent.push(new URL(request.url()).pathname); });
	return sent;
};
/** What a listener presses, once the page is done loading and has no more caches to list. */
async function press(page: Page, label: string) {
	await page.waitForLoadState('networkidle');
	const all = label === 'Add all to queue';
	if (all) await page.getByRole('main').getByRole('button', { name: 'More options', exact: true }).first().click();
	else if (label !== 'Save as playlist') await page.getByRole('list', { name: 'Wednesday morning songs' }).getByRole('listitem').first().click({ button: 'right' });
	return page.getByRole(label === 'Save as playlist' ? 'button' : 'menuitem', { name: all ? 'Add to queue' : label, exact: true });
}
const playing = (page: Page) => page.getByRole('listitem').filter({ hasText: ', now playing' });

for (const label of ['Play next', 'Add to queue', 'Go to song radio', 'Add to new playlist', 'Save as playlist']) {
	test(`${label} still happens, once, when the browser is slow to list its caches`, async ({ page, origin }) => {
		const api = await open(page, origin), sent = writes(page), radio: string[] = [];
		await page.route('**/v1/radio?**', (route) => {
			radio.push(route.request().url());
			return route.fulfill({ json: { items: daylist.tracks.slice(2, 5) } });
		});
		const item = await press(page, label);
		await expect(item).toBeVisible();
		await slowCaches(page, 1);
		await item.click();
		if (label === 'Save as playlist') await expect(page.getByRole('link', { name: 'View playlist' })).toBeVisible();
		else if (label === 'Add to new playlist') await expect(toasts(page)).toContainText('Added to');
		else await expect(page.getByRole('listitem').filter({ hasText: ', now playing' })).toContainText(daylist.tracks[label === 'Go to song radio' ? 2 : 0]!.title);
		await page.waitForTimeout(300);
		const writing = label.endsWith('playlist');
		expect(sent).toEqual(writing ? ['/v1/me/playlists'] : []);
		expect(api.playlists.size).toBe(writing ? 1 : 0);
		expect(radio).toHaveLength(label === 'Go to song radio' ? 1 : 0);
	});
}

for (const label of ['Play next', 'Add to queue', 'Add all to queue', 'Go to song radio', 'Hide this song']) {
	test(`${label} says so when the browser never lists its caches, and works once it does`, async ({ page, origin }) => {
		const api = await open(page, origin), asked: string[] = [];
		await page.route('**/v1/radio?**', (route) => route.fulfill({ json: { items: daylist.tracks.slice(2, 5) } }));
		await page.route('**/v1/me/hidden/**', (route) => route.fulfill({ json: { ok: true } }));
		page.on('request', (request) => { if (/\/v1\/(radio|me\/hidden\/)/.test(request.url())) asked.push(request.method()); });
		const item = await press(page, label);
		await slowCaches(page, Infinity);
		await item.click();
		await expect(toasts(page)).toContainText('Try again.');
		await expect(page.getByText(`${daylist.tracks.length} songs`)).toBeVisible();
		await expect(playing(page)).toHaveCount(0);
		expect(asked).toEqual([]);
		await slowCaches(page, 0);
		await (await press(page, label)).click();
		if (label === 'Hide this song') await expect(page.getByText(`${daylist.tracks.length - 1} songs`)).toBeVisible();
		else await expect(playing(page)).toHaveCount(1);
		await expect.poll(() => asked).toEqual({ 'Go to song radio': ['GET'], 'Hide this song': ['PUT'] }[label] ?? []);
		expect(api.playlists.size).toBe(0);
	});
}

for (const label of ['Play next', 'Add to queue', 'Add all to queue', 'Go to song radio', 'Hide this song', 'Add to new playlist', 'Save as playlist']) {
	for (const late of [false, true]) test(`${label} does nothing for a listener whom only the caches know to have left${late ? ', even if they tell late' : ''}`, async ({ page, origin }) => {
		const api = await open(page, origin), asked: string[] = [];
		page.on('request', (request) => { if (request.method() !== 'GET' || request.url().includes('/v1/radio')) asked.push(new URL(request.url()).pathname); });
		const item = await press(page, label);
		await expect(item).toBeVisible();
		await page.evaluate(() => caches.open('nntune.auth.pending.v1.unlocked.other'));
		if (late) await slowCaches(page, Infinity);
		await item.click();
		await expect(page.getByRole('button', { name: 'Try again' })).toBeVisible();
		await expect(page.getByRole('list', { name: 'Wednesday morning songs' })).toHaveCount(0);
		await expect(page.getByRole('menuitem')).toHaveCount(0);
		await expect(playing(page)).toHaveCount(0);
		await expect(toasts(page)).toHaveCount(0);
		expect(asked).toEqual([]);
		expect(api.playlists.size).toBe(0);
	});
}

for (const label of ['Add to new playlist', 'Save as playlist']) {
	test(`${label} says so when the browser never lists its caches, and works once it does`, async ({ page, origin }) => {
		const api = await open(page, origin), sent = writes(page);
		const item = await press(page, label);
		await expect(item).toBeVisible();
		await slowCaches(page, Infinity);
		await item.click();
		await expect(toasts(page)).toContainText('Try again.');
		await expect(page.getByText(`${daylist.tracks.length} songs`)).toBeVisible();
		expect(sent).toEqual([]);
		await slowCaches(page, 0);
		await (await press(page, label)).click();
		await expect.poll(() => api.playlists.size).toBe(1);
		if (label === 'Save as playlist') {
			await expect(page.getByRole('link', { name: 'View playlist' })).toBeVisible();
			await expect(toasts(page)).toHaveCount(0);
		}
		expect(sent).toEqual(['/v1/me/playlists']);
	});

	test(`${label} is dropped when another listener signs in while the browser lists its caches`, async ({ page, origin }) => {
		const api = await open(page, origin), sent = writes(page);
		const item = await press(page, label);
		await expect(item).toBeVisible();
		await page.route('**/v1/me/daylist**', (route) => route.fulfill({ json: { ...daylist, tracks: daylist.tracks.slice(0, 5) } }));
		await slowCaches(page, 1);
		await item.click();
		// The other tab's storage event has not arrived yet.
		await page.evaluate((key) => localStorage.setItem(key, 'next'), AUTH_GENERATION_KEY);
		await expect(page.getByText('5 songs')).toBeVisible();
		await expect(page.getByRole('menuitem')).toHaveCount(0);
		await page.waitForTimeout(1_000);
		expect(sent).toEqual([]);
		expect(api.playlists.size).toBe(0);
		await expect(toasts(page)).toHaveCount(0);
	});
}

test('Save pressed twice while the browser lists its caches is sent once', async ({ page, origin }) => {
	const api = await open(page, origin), sent = writes(page);
	const save = await press(page, 'Save as playlist');
	await expect(save).toBeVisible();
	await slowCaches(page, 2);
	await save.dblclick();
	await expect(page.getByRole('link', { name: 'View playlist' })).toBeVisible();
	await page.waitForTimeout(1_000);
	expect(sent).toEqual(['/v1/me/playlists']);
	expect(api.playlists.size).toBe(1);
});

test('no history says the Daylist is on its way and points at search', async ({ page, origin }) => {
	await open(page, origin, emptyDaylist);
	await expect(page.getByRole('heading', { name: 'Your Daylist is on its way' })).toBeVisible();
	await expect(page.getByText('Listen to a few songs and come back.')).toBeVisible();
	await expect(page.getByRole('link', { name: 'Find songs' })).toHaveAttribute('href', '/search');
	await expect(page.getByRole('button', { name: /^Play / })).toHaveCount(0);
});

test('signed-out and failed loads say so, and a failure shows its reference', async ({ page, origin }) => {
	await open(page, origin, 401);
	await expect(page.getByRole('link', { name: 'Sign in' })).toHaveAttribute('href', '/login');
	await open(page, origin, 503);
	await expect(page.getByRole('alert')).toContainText('Something went wrong.');
	await expect(page.getByRole('alert').getByText('0123456789abcdef')).toBeVisible();
	await page.unroute('**/v1/me/daylist**');
	await page.getByRole('button', { name: 'Try again' }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'Wednesday morning' })).toBeVisible();
});

for (const [name, viewport, touch] of [['desktop', { width: 1440, height: 900 }, false], ['foldable', { width: 884, height: 1104 }, false], ['phone', { width: 390, height: 844 }, true]] as const) {
	test(`screenshot ${name}`, async ({ browser, origin }) => {
		test.skip(!shotDir, 'set SHOT_DIR to write screenshots');
		await mkdir(shotDir!, { recursive: true });
		const context = await browser.newContext({ viewport, hasTouch: touch, isMobile: touch, colorScheme: 'dark' });
		const page = await context.newPage();
		for (const [file, reply] of [['ready', undefined], ['empty', emptyDaylist], ['signed-out', 401], ['error', 503]] as const) {
			await open(page, origin, reply);
			await expect(page.getByRole('heading').first()).toBeVisible();
			await settle(page);
			await page.screenshot({ path: `${shotDir}/daylist-${file}-${name}.png`, fullPage: true });
		}
		await open(page, origin, undefined);
		await page.getByRole('button', { name: 'Save as playlist' }).click();
		await page.screenshot({ path: `${shotDir}/daylist-saved-${name}.png`, fullPage: true });
		await installCatalogueMocks(page);
		await page.route('**/v1/me/daylist**', () => undefined);
		await page.goto(origin);
		await expect(page.getByRole('status')).toBeAttached();
		await page.screenshot({ path: `${shotDir}/daylist-loading-${name}.png` });
		await context.close();
	});
}
