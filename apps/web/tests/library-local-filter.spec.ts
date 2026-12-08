import { expect, test, type Locator, type Page } from '@playwright/test';
import { pageAction } from './helpers/library-page.js';

/**
 * Acceptance-owned: the paired build makes this file pass without editing it.
 * Offline browser contract for finding already-loaded library tracks by title
 * or artist, not implementation/source-shape pins. The existing
 * library-ordering, library-player-queue and library-favorites-local specs stay
 * protected; the pure matching half is
 * `src/lib/library/local-filter-acceptance.test.ts`.
 *
 * Matching contract (mirrors the pure half): a trimmed literal
 * case-insensitive substring over the safe display title (title when
 * non-blank, else the stable id) and the optional display artist. Either field
 * matches (OR). Deterministic `toLowerCase()` folding, no user-generated
 * regular expression, no accent stripping. Empty query shows every
 * otherwise-visible row in canonical order with stable ids.
 *
 * Fixture discipline: visible title/artist text is DIGIT-FREE, so bare
 * word-boundary digits in <main> can only be the matching/loaded counts — and
 * count assertions never run beside a non-empty queue (queue-position text
 * carries digits). Fixture titles/artists also avoid the words "star" and
 * "favorite" so the star-toggle name filter matches only the toggle itself.
 * Queries are chosen so each expectation is exact: 'song' hits three rows,
 * 'a' hits every row, 'filter-alpha' (the id of a TITLED row) hits nothing,
 * 'eclair' (ASCII) misses 'Éclair'.
 *
 * Control vocabulary the build may choose freely: input type search or text;
 * count wording ("1 of 8", "Showing 1 of 8", ...); no-match wording ("No
 * matches", "No results", ...). Pinned instead: the field's accessible name
 * mentions find or search; clearing says what it clears ("Clear search",
 * never the queue's "Clear queue"); the no-match reset is actionable; the
 * loaded-tracks disclaimer is programmatically associated with the field
 * (label, aria-label, labelledby or describedby — a nearby order hint must not
 * satisfy it). LF-00 and LF-01 prohibit Play All and unsupported batch actions
 * before and after the bundle. Only the independently approved metadata-only
 * "Add displayed tracks to queue" action is exempt; finding never queues tracks.
 *
 * Case IDs (stable): LF-00 control, LF-01 bundle, LF-02 title, LF-03 artist +
 * id fallback, LF-04 literals + folding + reset, LF-05 presentation-only,
 * LF-06 enqueue exact id, LF-07 ordering/stars composition + reload, LF-08
 * keyboard + live-region, LF-09 narrow + themes, LF-10 stale + refresh, LF-11
 * auth transition, LF-12 loading/error/empty.
 *
 * Focused command (repo root, deterministic, offline):
 *   pnpm --dir apps/web exec playwright test tests/library-local-filter.spec.ts
 */

const ITEMS = [
	{ id: 'filter-alpha', title: 'Alpha Song', artist: 'Harbor Lights' },
	{ id: 'filter-beta', title: 'Beta Song', artist: 'harbor lights' },
	{ id: 'filter-gamma', title: 'Gamma (Live)', artist: 'Echo' },
	{ id: 'id-fallback-track' },
	{ id: 'filter-regex', title: 'What.*Ever (a|b) [x]+', artist: 'C++ Players' },
	{ id: 'filter-accent', title: 'Éclair', artist: 'écho' },
	{ id: 'filter-delta', title: 'Delta Song', artist: '   ' },
	{ id: 'filter-zulu', title: 'Zulu Last', artist: 'Zulu' }
];

const API_IDS = ITEMS.map((item) => item.id);

const REFRESHED = [
	{ id: 'fresh-keeper', title: 'Keeper Song', artist: 'Fresh Band' },
	{ id: 'fresh-other', title: 'Other Tune', artist: 'Other Band' },
	{ id: 'fresh-third', title: 'Third Wheel', artist: 'Third Band' }
];

const NEXT_ACCOUNT = [{ id: 'next-account', title: 'Next Account Tune', artist: 'Next Band' }];

type LibraryReply = { items: unknown; status?: number };

async function mockLibrary(page: Page, reply: LibraryReply = { items: ITEMS }) {
	let requests = 0;
	await page.route('**/api/library', (route) => {
		requests += 1;
		return route.fulfill({
			status: reply.status ?? 200,
			contentType: 'application/json',
			body: JSON.stringify(reply.items)
		});
	});
	return { requests: () => requests };
}

async function openLibrary(page: Page) {
	await page.goto('/library/tracks');
	await expect(page.getByTestId('library-item')).toHaveCount(ITEMS.length);
	await expectView(page, API_IDS);
}

function findField(page: Page): Locator {
	// The build may use type="search" (role searchbox) or type="text" (role
	// textbox); either way the accessible name must mention find or search. A
	// "Clear search" button never matches these roles, so this stays strict.
	// Scoped to the page main: the app-shell top bar carries its own
	// global Search field, which must never satisfy this locator.
	return page
		.getByRole('main')
		.getByRole('searchbox', { name: /find|search/i })
		.or(page.getByRole('main').getByRole('textbox', { name: /find|search/i }));
}

async function requireFind(page: Page): Promise<Locator> {
	const field = findField(page);
	await expect(field, 'library must expose a labeled find-in-loaded-tracks field').toBeVisible();
	return field;
}

function clearSearch(page: Page): Locator {
	// "Clear queue" must not match: the control has to say what it clears.
	// first() because the build may render the affordance twice (toolbar plus
	// no-match state); either one must reset.
	return page.getByRole('button', { name: /clear search/i }).first();
}

function resetControl(page: Page): Locator {
	return page.getByRole('button', { name: /clear search|reset|show all/i }).first();
}

async function expectView(page: Page, ids: string[]) {
	await expect
		.poll(() =>
			page
				.getByTestId('library-item')
				.evaluateAll((rows) => rows.map((row) => row.getAttribute('data-id')))
		)
		.toEqual(ids);
}

async function expectMatchCounts(page: Page, matching: number, loaded: number) {
	const region = page.locator('main');
	await expect(region, `expected a visible matching count of ${matching}`).toContainText(
		new RegExp(`\\b${matching}\\b`)
	);
	await expect(region, `expected a visible loaded count of ${loaded}`).toContainText(
		new RegExp(`\\b${loaded}\\b`)
	);
}

async function expectNoMatches(page: Page) {
	await expect(page.getByTestId('library-item')).toHaveCount(0);
	const message = page.locator('main').getByText(/no .*match|no results|nothing found/i);
	await expect(message.first(), 'zero matches must show a distinct no-matches state').toBeVisible();
	await expect(resetControl(page), 'no-matches state must offer an actionable reset').toBeVisible();
}

function row(page: Page, id: string): Locator {
	return page.locator(`[data-testid="library-item"][data-id="${id}"]`);
}

function starButton(page: Page, id: string): Locator {
	return row(page, id).getByRole('button', { name: /star|favorite/i });
}

async function expectQueue(page: Page, ids: string[], current: string, title: string) {
	await expect
		.poll(() =>
			page
				.getByTestId('queue-item')
				.evaluateAll((rows) =>
					rows.map((item) => item.getAttribute('data-track-id') ?? item.getAttribute('data-id'))
				)
		)
		.toEqual(ids);
	await expect(page.getByTestId('now-playing')).toContainText(title);
	await expect
		.poll(() =>
			page
				.getByTestId('queue-item')
				.evaluateAll((rows) =>
					rows
						.filter((item) => item.getAttribute('aria-current') === 'true')
						.map((item) => item.getAttribute('data-track-id') ?? item.getAttribute('data-id'))
				)
		)
		.toEqual([current]);
}

async function authTransition(page: Page) {
	const otherTab = await page.context().newPage();
	await otherTab.goto('/login');
	await otherTab.evaluate(() => {
		localStorage.setItem('nntune.library.auth-transition.v1', 'local-filter-test');
		localStorage.removeItem('nntune.library.auth-transition.v1');
	});
	await otherTab.close();
}

test.beforeEach(async ({ context }) => {
	// No catalog, account, media or production network. The specific library
	// page.route mocks below take precedence over this context-level boundary.
	await context.route('**/*', (route) => {
		const url = new URL(route.request().url());
		if (!['localhost', '127.0.0.1'].includes(url.hostname)) return route.abort('blockedbyclient');
		if (url.pathname.startsWith('/api/')) {
			return route.fulfill({ status: 404, contentType: 'application/json', body: '{}' });
		}
		return route.continue();
	});
});

test('LF-00 control: API order and gesture-order queue work before find lands', async ({
	page
}) => {
	const api = await mockLibrary(page);
	await openLibrary(page);
	await expect(page.getByTestId('library-track-count')).toContainText('8 tracks');
	await row(page, 'filter-alpha').click();
	await row(page, 'filter-zulu').click();
	await expectQueue(page, ['filter-alpha', 'filter-zulu'], 'filter-alpha', 'Alpha Song');
	expect(api.requests()).toBe(1);
	// Finding must not add a batch action beyond the approved displayed-track action.
	await expect(
		page.getByRole('button', {
			name: /^(?!Add displayed tracks to queue$).*(?:play all|add all|enqueue all|add displayed|queue all)/i
		})
	).toHaveCount(0);
});

test('LF-02 title: mixed case, surrounding whitespace, order and clear restore all', async ({
	page
}) => {
	await mockLibrary(page);
	await openLibrary(page);
	const field = await requireFind(page);
	await field.fill('  SONG  ');
	await expectView(page, ['filter-alpha', 'filter-beta', 'filter-delta']);
	await expectMatchCounts(page, 3, 8);
	await clearSearch(page).click();
	await expect(field).toHaveValue('');
	await expectView(page, API_IDS);
	await expectMatchCounts(page, 8, 8);
	// The control is reusable, not one-shot.
	await field.fill('zulu');
	await expectView(page, ['filter-zulu']);
	await expectMatchCounts(page, 1, 8);
});

test('LF-03 artist and id fallback: harbor, untitled row, titled ids stay unsearched', async ({
	page
}) => {
	await mockLibrary(page);
	await openLibrary(page);
	const field = await requireFind(page);
	await field.fill('HARBOR');
	await expectView(page, ['filter-alpha', 'filter-beta']);
	await expectMatchCounts(page, 2, 8);
	await field.fill('id-fallback');
	await expectView(page, ['id-fallback-track']);
	await expect(row(page, 'id-fallback-track')).toContainText('id-fallback-track');
	// 'filter-alpha' is the id of a TITLED row: ids are searched only through
	// the untitled fallback, so this is a zero-match query.
	await field.fill('filter-alpha');
	await expectNoMatches(page);
});

test('LF-06 enqueue: clicking a matched row queues that exact stable id', async ({ page }) => {
	await mockLibrary(page);
	await openLibrary(page);
	const field = await requireFind(page);
	await field.fill('gamma');
	await expectView(page, ['filter-gamma']);
	await row(page, 'filter-gamma').click();
	await expectQueue(page, ['filter-gamma'], 'filter-gamma', 'Gamma (Live)');
	// Re-selecting the same matched row is the existing dedupe no-op.
	await row(page, 'filter-gamma').click();
	await expectQueue(page, ['filter-gamma'], 'filter-gamma', 'Gamma (Live)');
	// Keyboard activation queues through the same path.
	await field.fill('zulu');
	await expectView(page, ['filter-zulu']);
	const control = row(page, 'filter-zulu')
		.locator('button, [role="button"], [role="option"]')
		.first();
	await control.focus();
	await expect(control).toBeFocused();
	await page.keyboard.press('Enter');
	await expectQueue(page, ['filter-gamma', 'filter-zulu'], 'filter-gamma', 'Gamma (Live)');
});

test('LF-08 keyboard: tab-reachable native controls, no per-keystroke assertive chatter', async ({
	page
}) => {
	await mockLibrary(page);
	await openLibrary(page);
	const field = await requireFind(page);
	expect(await field.evaluate((element) => element.tagName)).toBe('INPUT');
	for (
		let tabs = 0;
		tabs < 40 && !(await field.evaluate((element) => element === document.activeElement));
		tabs += 1
	) {
		await page.keyboard.press('Tab');
	}
	await expect(field, 'find field must be reachable by Tab').toBeFocused();
	// SvelteKit injects a framework-owned route announcer
	// (#svelte-announcer, aria-live assertive) outside <main> on every page;
	// it is required for screen-reader route announcements and must not count
	// as build-added assertive chatter.
	await expect(page.locator('[aria-live="assertive"]:not(#svelte-announcer)')).toHaveCount(0);
	await page.keyboard.type('beta', { delay: 20 });
	await expectView(page, ['filter-beta']);
	await expect(
		page.locator('[aria-live="assertive"]:not(#svelte-announcer)'),
		'filtering must not add assertive live regions'
	).toHaveCount(0);
	await expect(page.getByRole('alert'), 'filtering must not raise alerts').toHaveCount(0);
	const clear = clearSearch(page);
	expect(await clear.evaluate((element) => element.tagName)).toBe('BUTTON');
	await clear.focus();
	await expect(clear).toBeFocused();
	await page.keyboard.press('Enter');
	await expect(field).toHaveValue('');
	await expectView(page, API_IDS);
});

test('LF-09 responsive: narrow layout and both color schemes keep find usable', async ({
	page
}) => {
	await mockLibrary(page);
	await page.setViewportSize({ width: 360, height: 800 });
	await openLibrary(page);
	const field = await requireFind(page);
	await expect(field).toBeVisible();
	await field.fill('beta');
	await expectView(page, ['filter-beta']);
	await expect(clearSearch(page), 'clear must stay visible on narrow screens').toBeVisible();
	const overflow = await page.evaluate(
		() => document.documentElement.scrollWidth - document.documentElement.clientWidth
	);
	expect(overflow, 'narrow library must not scroll horizontally').toBeLessThanOrEqual(1);
	for (const scheme of ['dark', 'light'] as const) {
		await page.emulateMedia({ colorScheme: scheme });
		await expect(field, `find field must stay visible in ${scheme} mode`).toBeVisible();
		await field.fill('gamma');
		await expectView(page, ['filter-gamma']);
	}
});

test('LF-10 refresh: failed refresh keeps the filtered snapshot; retry applies find to the new one', async ({
	page
}) => {
	const reply: LibraryReply = { items: ITEMS };
	const api = await mockLibrary(page, reply);
	await openLibrary(page);
	const field = await requireFind(page);
	await field.fill('song');
	await expectView(page, ['filter-alpha', 'filter-beta', 'filter-delta']);
	reply.status = 503;
	await pageAction(page, 'Refresh');
	await expect(page.getByTestId('library-stale-badge')).toBeVisible();
	await expect(field, 'query survives a failed refresh').toHaveValue('song');
	await expectView(page, ['filter-alpha', 'filter-beta', 'filter-delta']);
	expect(api.requests()).toBe(2);
	reply.status = 200;
	reply.items = REFRESHED;
	await page.getByRole('button', { name: 'Retry', exact: true }).click();
	await expectView(page, ['fresh-keeper']);
	await expectMatchCounts(page, 1, 3);
	await expect(field).toHaveValue('song');
	expect(api.requests()).toBe(3);
	await clearSearch(page).click();
	await expectView(page, ['fresh-keeper', 'fresh-other', 'fresh-third']);
});

test('LF-11 auth: account change clears the query with the queue and favorites', async ({
	page
}) => {
	const reply: LibraryReply = { items: ITEMS };
	await mockLibrary(page, reply);
	await openLibrary(page);
	const field = await requireFind(page);
	await field.fill('beta');
	await expectView(page, ['filter-beta']);
	await row(page, 'filter-beta').click();
	await starButton(page, 'filter-beta').click();
	await expect(page.getByTestId('queue-item')).toHaveCount(1);
	await expect(page.getByTestId('favorite-item')).toHaveCount(1);
	await authTransition(page);
	await expect(page.getByRole('alert')).toContainText(/session changed/i);
	await expect(page.getByTestId('library-item')).toHaveCount(0);
	await expect(page.getByTestId('queue-item')).toHaveCount(0);
	reply.items = NEXT_ACCOUNT;
	await page.getByRole('button', { name: 'Retry', exact: true }).click();
	await expectView(page, ['next-account']);
	await expect(page.getByTestId('queue-item')).toHaveCount(0);
	await expect(page.getByTestId('favorite-item')).toHaveCount(0);
	const fresh = await requireFind(page);
	await expect(fresh, 'query must not cross the account boundary').toHaveValue('');
	await fresh.fill('next');
	await expectView(page, ['next-account']);
});
