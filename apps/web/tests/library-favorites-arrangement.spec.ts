import { expect, test, type Locator, type Page } from '@playwright/test';

/**
 * Acceptance-owned: the builder must not edit this file or sibling favorites tests.
 * Uses the real library page, scoped browser storage and queue; only HTTP is mocked.
 * No proposed helper imports: RED must be a browser assertion, not a missing API.
 * FAVORDER-01..09 are stable case IDs. Pure movement has no exported baseline seam;
 * these exercise the same ordered-ID contract through its existing UI/storage seams.
 */
const ITEMS = [
	{ id: 'arr-z', title: 'Zulu Song', artist: 'Harbor Lights' },
	{ id: 'arr-a', title: 'Alpha Song', artist: 'Cedar' },
	{ id: 'arr-m', title: 'Mike Song', artist: 'Harbor Lights' }
];
const CONTEXT = 'arrangement-account';
const CONTEXT_KEY = 'nntune.library.auth-context.v1';
const TRANSITION_KEY = 'nntune.library.auth-transition.v1';
const KEY_BASE = 'nntune.library.favorites.v1';
const KEY = `${KEY_BASE}.${CONTEXT}`;
const ALL = ['arr-z', 'arr-a', 'arr-m'];

function section(page: Page): Locator {
	return page.getByTestId('favorites-section');
}
function move(page: Page, title: string, direction: 'up' | 'down'): Locator {
	return section(page).getByRole('button', { name: `Move favorite ${title} ${direction}`, exact: true });
}
function star(page: Page, id: string): Locator {
	return page.locator(`[data-testid="library-item"][data-id="${id}"]`)
		.getByRole('button', { name: /^(?:Unstar|Star) / });
}
async function expectIds(page: Page, ids: string[]): Promise<void> {
	await expect.poll(() => page.getByTestId('favorite-item').evaluateAll((nodes) =>
		nodes.map((node) => node.getAttribute('data-id')))).toEqual(ids);
}
async function stored(page: Page): Promise<unknown> {
	return page.evaluate((key) => navigator.locks.request(key, () => JSON.parse(localStorage.getItem(key) ?? 'null')), KEY);
}
async function open(page: Page, ids: string[], items = ITEMS): Promise<void> {
	await page.addInitScript(({ contextKey, context, key, ids }) => {
		// Seed only the first document, never overwrite the order on reload.
		if (sessionStorage.getItem('test.arrangement.seeded')) return;
		sessionStorage.setItem('test.arrangement.seeded', '1');
		sessionStorage.setItem(contextKey, context);
		localStorage.setItem(key, JSON.stringify(ids));
	}, { contextKey: CONTEXT_KEY, context: CONTEXT, key: KEY, ids });
	await page.route('**/api/library', (route) => route.fulfill({
		status: 200, contentType: 'application/json', body: JSON.stringify(items)
	}));
	await page.goto('/library/tracks');
	await expect(page.getByTestId('library-item')).toHaveCount(items.length);
	await expect(section(page)).toBeVisible();
	await expectIds(page, ids.filter((id) => items.some((item) => item.id === id)));
}
async function activate(page: Page, title: string, direction: 'up' | 'down'): Promise<void> {
	const button = move(page, title, direction);
	// Deliberate assertion-RED on baseline, before an action can time out.
	await expect(button, 'labeled favorite movement control must be available').toBeVisible();
	await expect(button).toBeEnabled();
	await button.click();
}
async function faultStorage(page: Page, kind: 'getter' | 'write'): Promise<void> {
	await page.evaluate(({ kind, base }) => {
		const descriptor = Object.getOwnPropertyDescriptor(window, 'localStorage')!;
		const setItem = Storage.prototype.setItem;
		if (kind === 'getter') {
			Object.defineProperty(window, 'localStorage', { configurable: true, get() {
				throw new DOMException('Storage unavailable', 'SecurityError');
			} });
		} else {
			const storage = window.localStorage;
			Storage.prototype.setItem = function (key, value) {
				if (this === storage && key.startsWith(`${base}.`)) {
					throw new DOMException('Favorites quota', 'QuotaExceededError');
				}
				return setItem.call(this, key, value);
			};
		}
		Reflect.set(window, '__restoreArrangementStorage', () => {
			Object.defineProperty(window, 'localStorage', descriptor);
			Storage.prototype.setItem = setItem;
		});
	}, { kind, base: KEY_BASE });
}

const audits = new WeakMap<Page, { errors: string[]; mutations: string[] }>();

test.beforeEach(async ({ page }) => {
	const audit = { errors: [] as string[], mutations: [] as string[] };
	audits.set(page, audit);
	page.on('pageerror', (error) => audit.errors.push(error.message));
	page.on('request', (request) => {
		if (request.method() !== 'GET') audit.mutations.push(`${request.method()} ${new URL(request.url()).pathname}`);
	});
	// No live backend, including unexpected mutations or external providers.
	await page.context().route('**/*', (route) => {
		const url = new URL(route.request().url());
		if (!['localhost', '127.0.0.1'].includes(url.hostname)) return route.abort('blockedbyclient');
		if (/^\/(?:api|v1)(?:\/|$)/.test(url.pathname)) return route.abort('blockedbyclient');
		return route.continue();
	});
});

test.afterEach(async ({ page }) => {
	const audit = audits.get(page)!;
	expect.soft(audit.errors, 'arrangement/storage must not cause an uncaught browser error').toEqual([]);
	expect.soft(audit.mutations, 'favorites arrangement must remain device-local').toEqual([]);
});

test('[FAVORDER-03] swaps visible stable IDs in complete-array slots without displacing hidden IDs', async ({ page }) => {
	await open(page, ['gone-first', 'arr-z', 'gone-between', 'arr-a', 'arr-m', 'gone-last']);
	await activate(page, 'Alpha Song', 'up');
	await expectIds(page, ['arr-a', 'arr-z', 'arr-m']);
	expect(await stored(page)).toEqual(['gone-first', 'arr-a', 'gone-between', 'arr-z', 'arr-m', 'gone-last']);
	await activate(page, 'Alpha Song', 'down');
	await expectIds(page, ALL);
	expect(await stored(page)).toEqual(['gone-first', 'arr-z', 'gone-between', 'arr-a', 'arr-m', 'gone-last']);
	await activate(page, 'Mike Song', 'up');
	await expectIds(page, ['arr-z', 'arr-m', 'arr-a']);
	expect(await stored(page)).toEqual(['gone-first', 'arr-z', 'gone-between', 'arr-m', 'arr-a', 'gone-last']);
	// Previously absent IDs become visible in their original complete-array slots.
	const expanded = [...ITEMS, ...['gone-first', 'gone-between', 'gone-last'].map((id) => ({ id, title: id, artist: '' }))];
	await page.route('**/api/library', (route) => route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(expanded) }));
	await page.getByRole('button', { name: 'Refresh', exact: true }).click();
	await expect(page.getByTestId('library-item')).toHaveCount(6);
	await expectIds(page, ['gone-first', 'arr-z', 'gone-between', 'arr-m', 'arr-a', 'gone-last']);
});

test('[FAVORDER-04] reload restores arrangement only after authenticated library success with the existing scoped key', async ({ page }) => {
	await open(page, ALL);
	await activate(page, 'Mike Song', 'up');
	await expectIds(page, ['arr-z', 'arr-m', 'arr-a']);
	expect(await stored(page)).toEqual(['arr-z', 'arr-m', 'arr-a']);
	let release!: () => void;
	const pending = new Promise<void>((resolve) => { release = resolve; });
	await page.route('**/api/library', async (route) => {
		await pending;
		await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(ITEMS) });
	});
	await page.reload({ waitUntil: 'domcontentloaded' });
	try {
		await expect(page.getByText('Loading your library…', { exact: true })).toBeVisible();
		await expect(page.getByTestId('favorite-item')).toHaveCount(0);
	} finally { release(); }
	await expectIds(page, ['arr-z', 'arr-m', 'arr-a']);
	expect(await page.evaluate((key) => sessionStorage.getItem(key), CONTEXT_KEY)).toBe(CONTEXT);
	expect(await page.evaluate(() => Object.keys(localStorage).filter((key) => key.startsWith('nntune.library.favorites.')))).toEqual([KEY]);
});

for (const kind of ['getter', 'write'] as const) {
	for (const recovery of ['move', 'toggle'] as const) {
		test(`[FAVORDER-05:${kind}:${recovery}] failed moves stay in memory until the next successful edit`, async ({ page }) => {
			await open(page, ['arr-z', 'hidden', 'arr-a', 'arr-m']);
			await faultStorage(page, kind);
			await activate(page, 'Mike Song', 'up');
			await expectIds(page, ['arr-z', 'arr-m', 'arr-a']);
			await activate(page, 'Zulu Song', 'down');
			await expectIds(page, ['arr-m', 'arr-z', 'arr-a']);
			await page.route('**/api/library', (route) => route.fulfill({
				status: 200, contentType: 'application/json',
				body: JSON.stringify(ITEMS.map((item) => item.id === 'arr-a' ? { ...item, artist: 'Refreshed artist' } : item))
			}));
			await page.getByRole('button', { name: 'Refresh', exact: true }).click();
			await expect(page.locator('[data-testid="library-item"][data-id="arr-a"]')).toContainText('Refreshed artist');
			await expectIds(page, ['arr-m', 'arr-z', 'arr-a']);
			await page.evaluate((key) => navigator.locks.request(key, () => {}), KEY);
			await page.evaluate(() => Reflect.get(window, '__restoreArrangementStorage')());
			if (recovery === 'move') {
				await activate(page, 'Alpha Song', 'up');
				expect(await stored(page)).toEqual(['arr-a', 'hidden', 'arr-z', 'arr-m']);
			} else {
				await star(page, 'arr-z').click();
				expect(await stored(page)).toEqual(['hidden', 'arr-a', 'arr-m']);
			}
			await page.reload();
			await expectIds(page, recovery === 'move' ? ['arr-a', 'arr-z', 'arr-m'] : ['arr-a', 'arr-m']);
		});
	}
}

test('[FAVORDER-06] remove and re-star use the latest arranged membership without duplication', async ({ page }) => {
	await open(page, ALL);
	await activate(page, 'Mike Song', 'up');
	await expectIds(page, ['arr-z', 'arr-m', 'arr-a']);
	await star(page, 'arr-z').click();
	await expectIds(page, ['arr-m', 'arr-a']);
	await expect(move(page, 'Mike Song', 'up')).toBeDisabled();
	await star(page, 'arr-z').click();
	await expectIds(page, ['arr-m', 'arr-a', 'arr-z']);
	await activate(page, 'Zulu Song', 'up');
	await expectIds(page, ['arr-m', 'arr-z', 'arr-a']);
	expect(await stored(page)).toEqual(['arr-m', 'arr-z', 'arr-a']);
});

test('a retired move reconciles durable favorites without dropping a visit-only star', async ({ page }) => {
	await open(page, ['arr-z', 'arr-m']);
	await faultStorage(page, 'write');
	await star(page, 'arr-a').click();
	expect(await stored(page)).toEqual(['arr-z', 'arr-m']);
	await open(await page.context().newPage(), ['arr-z']);
	await activate(page, 'Mike Song', 'up');
	await expectIds(page, ['arr-z', 'arr-a']);
	await expect(page.getByTestId('favorites-announcement')).toBeEmpty();
});

for (const crossesVisitOnly of [false, true]) {
	test(`a peer update preserves a move across a ${crossesVisitOnly ? 'visit-only' : 'saved'} favorite`, async ({ page }) => {
		const initial = ['arr-z', 'hidden', 'arr-m'];
		const items = [...ITEMS, { id: 'arr-b', title: 'Bravo Song', artist: '' }, { id: 'arr-c', title: 'Charlie Song', artist: '' }];
		await open(page, initial, items);
		await faultStorage(page, 'write');
		await star(page, 'arr-a').click();
		const announcement = page.getByTestId('favorites-announcement');
		for (let i = 0; i < 2; i++) await activate(page, 'Alpha Song', 'up');
		await expect(announcement).toHaveText('Alpha Song moved to 1 of 3');
		if (crossesVisitOnly) {
			await star(page, 'arr-b').click();
			for (let i = 0; i < 2; i++) await activate(page, 'Bravo Song', 'up');
			await expect(announcement).toHaveText('Bravo Song moved to 2 of 4');
		}
		expect(await stored(page)).toEqual(initial);
		await page.evaluate(() => Reflect.get(window, '__restoreArrangementStorage')());
		const saved = crossesVisitOnly ? ['arr-z', 'hidden', 'arr-c', 'arr-m'] : ['arr-m', 'hidden', 'arr-z', 'arr-b'];
		await open(await page.context().newPage(), saved, items);
		await activate(page, crossesVisitOnly ? 'Bravo Song' : 'Alpha Song', crossesVisitOnly ? 'up' : 'down');
		await expect(announcement).toHaveText(crossesVisitOnly ? 'Bravo Song moved to 2 of 5' : 'Alpha Song moved to 3 of 4');
		await page.route('**/api/library', (route) => route.fulfill({ json: [...items, { id: 'hidden', title: 'Hidden Song', artist: '' }] }));
		await page.getByRole('button', { name: 'Refresh', exact: true }).click();
		await expectIds(page, crossesVisitOnly ? ['arr-z', 'arr-b', 'hidden', 'arr-a', 'arr-c', 'arr-m'] : ['arr-m', 'hidden', 'arr-z', 'arr-a', 'arr-b']);
		expect(await stored(page)).toEqual(saved);
	});
}

async function holdFavorites(page: Page): Promise<() => Promise<void>> {
	await page.evaluate((key) => new Promise<void>((ready) => {
		void navigator.locks.request(key, () => new Promise<void>((release) => {
			Reflect.set(window, 'releaseFavorites', release);
			ready();
		}));
	}), KEY);
	return () => page.evaluate(() => Reflect.get(window, 'releaseFavorites')());
}

for (const unstar of [true, false]) {
	test(`queue ${unstar ? 'Unstar all' : 'Star all'} retains its direction after reconciliation`, async ({ page }) => {
		const both = ['arr-z', 'arr-m'], mixed = ['arr-z', 'arr-a'];
		await page.setViewportSize({ width: 1280, height: 2400 }); // Scroll is a deliberate menu dismissal.
		await open(page, unstar ? both : mixed);
		const playButtons = page.getByTestId('library-item').getByRole('button', { name: /^(Zulu|Mike) Song/ });
		for (const button of await playButtons.all()) await button.click();
		const rows = page.getByTestId('queue-item');
		await expect(rows).toHaveCount(2);
		for (const checkbox of await rows.getByRole('checkbox').all()) await checkbox.check();
		const release = await holdFavorites(page);
		await activate(page, 'Zulu Song', 'down');
		await expectIds(page, [...(unstar ? both : mixed)].reverse());
		await rows.first().getByTestId('queue-more').click();
		const action = page.getByRole('menuitem', { name: unstar ? 'Unstar all' : 'Star all', exact: true });
		await action.focus();
		const peerOrder = unstar ? mixed : both;
		await page.evaluate(([key, ids]) => localStorage.setItem(key, JSON.stringify(ids)), [KEY, peerOrder] as const);
		await release();
		const rebased = [...peerOrder].reverse();
		await expectIds(page, rebased);
		await expect(action).toBeFocused();
		await page.keyboard.press('Enter');
		await expect(page.getByTestId('favorites-announcement')).toHaveText(unstar ? 'Removed 1 track from favorites.' : 'Starred 0 tracks; 2 were already starred.');
		const expected = unstar ? ['arr-a'] : rebased;
		expect(await stored(page)).toEqual(expected);
		await expectIds(page, expected);
	});
}

test('Library Star all sends the full selection when a peer removes a star', async ({ page }) => {
	await open(page, ['arr-z']);
	const peer = await page.context().newPage();
	await open(peer, ['arr-z']);
	await page.getByRole('button', { name: 'Select all', exact: true }).click();
	await page.getByTestId('track-more').first().click();
	await star(peer, 'arr-z').click();
	await expect.poll(() => stored(peer)).toEqual([]);
	const release = await holdFavorites(peer);
	await page.getByRole('menuitem', { name: 'Star all', exact: true }).click();
	await expect.poll(() => page.evaluate(async (key) => (await navigator.locks.query()).pending?.some((lock) => lock.name === key), KEY)).toBe(true);
	expect(await peer.evaluate((key) => localStorage.getItem(key), KEY)).toBe('[]');
	await release();
	expect(((await stored(page)) as string[]).sort()).toEqual([...ALL].sort());
});

test('[FAVORDER-07] an auth transition purges a pending arrangement and never restores another account order', async ({ page }) => {
	await open(page, ALL);
	await faultStorage(page, 'write');
	await activate(page, 'Mike Song', 'up');
	await expectIds(page, ['arr-z', 'arr-m', 'arr-a']);
	const other = await page.context().newPage();
	await other.goto('/login');
	await other.evaluate((key) => {
		localStorage.setItem(key, 'arrangement-auth-transition');
		localStorage.removeItem(key);
	}, TRANSITION_KEY);
	await expect(page.getByRole('alert')).toContainText(/session changed/i);
	await expect(page.getByTestId('favorite-item')).toHaveCount(0);
	await other.close();
	await page.evaluate(() => Reflect.get(window, '__restoreArrangementStorage')());
	expect(await stored(page)).toBeNull();
	await page.getByRole('button', { name: 'Retry', exact: true }).click();
	await expect(page.getByTestId('library-item')).toHaveCount(3);
	await expect(page.getByTestId('favorites-empty')).toBeVisible();
	const nextContext = await page.evaluate((key) => sessionStorage.getItem(key), CONTEXT_KEY);
	expect(nextContext).not.toBeNull();
	expect(nextContext).not.toBe(CONTEXT);
	// Even a surviving old-account record must not bootstrap into the new scope.
	await page.evaluate((key) => localStorage.setItem(key, JSON.stringify(['arr-a', 'arr-m'])), KEY);
	await page.reload();
	await expect(page.getByTestId('library-item')).toHaveCount(3);
	await expectIds(page, []);
	await star(page, 'arr-z').click();
	await expectIds(page, ['arr-z']);
	// The new account's row can render before the star reaches storage.
	await expect.poll(() => page.evaluate(({ base, context }) => JSON.parse(localStorage.getItem(`${base}.${context}`) ?? 'null'),
		{ base: KEY_BASE, context: nextContext })).toEqual(['arr-z']);
});

test('[FAVORDER-09] a refreshed-away favorite has no remaining move action and surviving neighbors use visible boundaries', async ({ page }) => {
	await open(page, ['arr-z', 'hidden', 'arr-a', 'arr-m']);
	await page.route('**/api/library', (route) => route.fulfill({
		status: 200, contentType: 'application/json', body: JSON.stringify([ITEMS[0], ITEMS[2]])
	}));
	await page.getByRole('button', { name: 'Refresh', exact: true }).click();
	await expect(page.getByTestId('library-item')).toHaveCount(2);
	await expectIds(page, ['arr-z', 'arr-m']);
	await expect(move(page, 'Alpha Song', 'up')).toHaveCount(0);
	await expect(move(page, 'Zulu Song', 'up')).toBeDisabled();
	await expect(move(page, 'Mike Song', 'down')).toBeDisabled();
	await activate(page, 'Mike Song', 'up');
	await expectIds(page, ['arr-m', 'arr-z']);
	expect(await stored(page)).toEqual(['arr-m', 'hidden', 'arr-a', 'arr-z']);
});
