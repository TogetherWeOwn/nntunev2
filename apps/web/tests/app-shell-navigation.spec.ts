import { expect, test, type Locator, type Page } from '@playwright/test';
import { PRIVATE_MUSIC } from '../../../e2e/helpers/private-music-journey.js';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { mockInvitedLibraryPlayback } from './fixtures/invited-library-playback.js';
import { test as invitedLibraryTest } from './helpers/private-music-fixture.js';

const PRESENCE_TIMEOUT = 3000;
const BUILDER = 'Builder: add the compact shell nav landmark to the root layout.';
const SHELL_BUILDER = 'Builder (app shell): see the v2 contract in this file header.';

/**
 * The shell nav, located by its landmark name. The old locator keyed on
 * owning the retired import link; the landmark is now
 * located the way assistive technology finds it. `getByRole` only matches
 * the accessibility tree, so a CSS-hidden per-breakpoint duplicate does
 * not double-count.
 */
function shellNav(page: Page): Locator {
	return page.getByRole('navigation', { name: 'Primary', exact: true });
}

// ── Legacy (v1) helpers: used ONLY by tests marked SUPERSEDED v1. They are
// deleted with those tests at activation. Kept tests use the
// generation-aware helpers further down.

function skipLink(page: Page): Locator {
	return page.getByRole('link', { name: /skip to (main )?content/i });
}

function currentMarkers(page: Page): Locator {
	return shellNav(page).locator('[aria-current="page"]');
}

async function mockLibrary(page: Page, status: number, body: unknown): Promise<void> {
	await page.route('**/api/library', (route) =>
		route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) })
	);
}

/** Account pages without backend or paywall interference (no 402/429 here). */
async function mockAccountApis(page: Page): Promise<void> {
	await page.route('**/v1/me/*', (route) =>
		route.fulfill({ status: 503, contentType: 'application/json', body: '{}' })
	);
	await page.route('**/v1/me/subscription', (route) =>
		route.fulfill({
			status: 200,
			contentType: 'application/json',
			body: JSON.stringify({
				state: 'no_subscription',
				planId: null,
				status: null,
				currentPeriodEnd: null,
				graceUntil: null,
				cancelAtPeriodEnd: false
			})
		})
	);
}

async function expectShellPresent(page: Page, where: string): Promise<void> {
	await expect(
		shellNav(page),
		`expected one app-shell nav landmark named "Primary" on ${where}; ` +
			`got none. ${BUILDER}`
	).toHaveCount(1, { timeout: PRESENCE_TIMEOUT });
}

// ── Generation-aware helpers (kept cases + all v2 cases) ──────────────
//
// "v1" is today's horizontal three-link shell; "v2" is the app-shell
// redesign. Kept cases assert behaviour that must hold on BOTH, so these
// helpers branch on the detected generation. The branch is transition
// scaffolding: when the last SUPERSEDED v1 test is deleted at activation,
// delete the v1 branches too. Headline shape (exact labels, markers, tab
// order, route allowlist) is pinned strictly by the v2 cases, never by
// these tolerant helpers.

/** Some shell chrome (app shell or public header) is present. */
async function expectShellChrome(page: Page, where: string): Promise<void> {
	await expect(
		page.getByTestId('shell-topbar'),
		`expected the shell top bar on ${where}. ${SHELL_BUILDER}`
	).toHaveCount(1, { timeout: PRESENCE_TIMEOUT });
}

/** The Library primary destination link ("Library" today, "Your Library" in v2). */
function libraryDestinationLink(page: Page): Locator {
	return shellNav(page).getByRole('link', { name: /^(?:Your )?Library$/ });
}

function homeDestinationLink(page: Page): Locator {
	return shellNav(page).getByRole('link', { name: 'Home', exact: true });
}

function searchDestinationLink(page: Page): Locator {
	return shellNav(page).getByRole('link', { name: 'Search', exact: true });
}

function accountMenuButton(page: Page): Locator {
	return page.getByRole('button', { name: 'Account menu', exact: true });
}

/** Navigate to the account area through the shell. */
async function goToAccount(page: Page): Promise<void> {
	// Account lives in the top-bar account menu.
	await accountMenuButton(page).click();
	await page
		.getByRole('menuitem', { name: 'Account', exact: true })
		.or(page.getByRole('link', { name: 'Account', exact: true }))
		.first()
		.click();
}

type Destination = 'Home' | 'Search' | 'Library' | 'Account' | 'Settings';

/**
 * The current-marker contract, either generation. Exact v2 marker rules
 * are the decision table in the file header; Home/Search/Settings are
 * v2-only destinations (used by v2 cases).
 */
async function expectCurrentDestination(
	page: Page,
	path: string,
	expected: Destination | null
): Promise<void> {
	if (expected === null) {
		if ((await shellNav(page).count()) > 0) {
			await expect(
				currentMarkers(page),
				`expected no aria-current marker in the Primary nav on ${path}. ` +
					'Builder: mark only Home/Search/Your Library by pathname boundary.'
			).toHaveCount(0, { timeout: PRESENCE_TIMEOUT });
		}
		return;
	}
	if (expected === 'Account' || expected === 'Settings') {
		// Not a primary destination: the Primary nav stays unmarked and the
		// opened account menu's entry carries the marker instead.
		await expect(
			currentMarkers(page),
			`expected no Primary-nav marker on ${path} (${expected} is not a primary destination). ` +
				'Builder: carry the marker on the account-menu entry, not the rail/tab bar.'
		).toHaveCount(0, { timeout: PRESENCE_TIMEOUT });
		await accountMenuButton(page).click();
		const entry = page
			.getByRole('menuitem', { name: expected, exact: true })
			.or(page.getByRole('link', { name: expected, exact: true }))
			.first();
		await expect(
			entry,
			`expected the account menu's "${expected}" entry marked aria-current="page" on ${path}. ${SHELL_BUILDER}`
		).toHaveAttribute('aria-current', 'page', { timeout: PRESENCE_TIMEOUT });
		await page.keyboard.press('Escape');
		// The account subnav is a separate landmark: the shell must not steal its marker.
		if (path.startsWith('/account/')) {
			const subnav = page.getByRole('navigation', { name: 'Account', exact: true });
			await expect(
				subnav.locator('[aria-current="page"]'),
				`expected the account subnav to keep its own current marker on ${path}. ` +
					'Builder: leave the account subnav untouched.'
			).toHaveCount(1, { timeout: PRESENCE_TIMEOUT });
		}
		return;
	}
	const link =
		expected === 'Home'
			? homeDestinationLink(page)
			: expected === 'Search'
				? searchDestinationLink(page)
				: libraryDestinationLink(page);
	await expect(
		link,
		`expected the ${expected} destination (and only it) marked aria-current="page" on ${path}. ${SHELL_BUILDER}`
	).toHaveAttribute('aria-current', 'page', { timeout: PRESENCE_TIMEOUT });
	await expect(
		currentMarkers(page),
		`expected exactly one aria-current marker in the Primary nav on ${path}. ` +
			'Builder: mark only the longest pathname-boundary match.'
	).toHaveCount(1, { timeout: PRESENCE_TIMEOUT });
}

/** Shell destinations are reachable without typing a URL, either generation. */
async function expectShellDestinationsDiscoverable(page: Page, where: string): Promise<void> {
	await expectShellPresent(page, where);
	await expect(
		libraryDestinationLink(page),
		`expected the Library destination link visible on ${where}. ${BUILDER}`
	).toBeVisible({ timeout: PRESENCE_TIMEOUT });
	await expect(homeDestinationLink(page)).toBeVisible();
	await expect(searchDestinationLink(page)).toBeVisible();
	await expect(
		accountMenuButton(page),
		`expected the account-menu button visible on ${where}. ${SHELL_BUILDER}`
	).toBeVisible({ timeout: PRESENCE_TIMEOUT });
}

/** Tab forward until `target` holds focus (bounded); true when reached. */
async function tabUntilFocused(page: Page, target: Locator, maxTabs = 60): Promise<boolean> {
	for (let tab = 0; tab < maxTabs; tab += 1) {
		await page.keyboard.press('Tab');
		const focused = await target
			.evaluate((element) => element === document.activeElement)
			.catch(() => false);
		if (focused) return true;
	}
	return false;
}

/**
 * The focused skip link must be visibly revealed, not just focused:
 * `toBeVisible` passes for an off-viewport transform, so assert the rendered
 * box intersects the viewport. Pins the `:focus-visible` reveal in the root
 * layout (deleting it leaves the link translated above the viewport).
 */
async function expectSkipLinkRevealed(page: Page, where: string): Promise<void> {
	const box = await skipLink(page).boundingBox();
	expect(
		box,
		`expected the focused skip link on ${where} to have a rendered box. ` +
			'Builder: keep the skip link rendered (off-viewport when idle), not display:none.'
	).not.toBeNull();
	if (!box) return;
	const viewportHeight = page.viewportSize()?.height ?? 800;
	expect(
		box.y + box.height,
		`expected the focused skip link on ${where} to be revealed inside the viewport, ` +
			`got box y=${box.y} height=${box.height} (bottom ${box.y + box.height}). ` +
			'Builder: keep the .skip-link:focus-visible reveal that cancels the idle translate.'
	).toBeGreaterThan(0);
	expect(
		box.y,
		`expected the focused skip link on ${where} to sit below the viewport top, got y=${box.y}. ` +
			'Builder: keep the .skip-link:focus-visible reveal at the top of the viewport.'
	).toBeLessThan(viewportHeight);
}

test('[NAV-03] client-side navigation updates the marker without a reload', async ({ page }) => {
	await mockLibrary(page, 200, []);
	await mockAccountApis(page);
	// Starts on an app route (not `/`): in the new shell `/` is the public
	// landing without the Primary landmark. The journey — library → account, markers
	// following, no reload — preserves the surviving destinations.
	await page.goto('/library');
	await expectShellPresent(page, '/library');
	await expectCurrentDestination(page, '/library', 'Library');
	await page.evaluate(() => {
		(window as unknown as { __shellNavMarker: string }).__shellNavMarker = 'still-here';
	});

	await goToAccount(page);
	await expect(page).toHaveURL(/\/account/);
	await expect(
		page.getByRole('navigation', { name: 'Account', exact: true }),
		'expected the shell account path to land on a real account page showing the account subnav. ' +
			'Builder: point Account at an existing /account/* route (bare /account has no page).'
	).toBeVisible();
	await expectCurrentDestination(page, '/account (client nav)', 'Account');

	await libraryDestinationLink(page).click();
	await expect(page).toHaveURL(/\/library$/);
	await expectCurrentDestination(page, '/library (client nav, back)', 'Library');

	const marker = await page.evaluate(
		() => (window as unknown as { __shellNavMarker?: string }).__shellNavMarker
	);
	expect(
		marker,
		'expected shell-link clicks to navigate client-side (window state survived); ' +
			'got a full reload. Builder: use native SvelteKit <a href> links.'
	).toBe('still-here');
	await expect(
		page.locator('main'),
		'expected exactly one main landmark after client-side navigation. ' +
			'Builder: do not add nested <main> elements.'
	).toHaveCount(1);
});

test('[NAV-08c] links stay discoverable with an unavailable library', async ({ page }) => {
	await mockAccountApis(page);
	await mockLibrary(page, 404, { error: 'not found' });
	await page.goto('/library');
	await expect(page.getByRole('main')).toContainText(/not available yet/i);
	await expectShellPresent(page, 'unavailable /library');
	await expectShellDestinationsDiscoverable(page, 'library state under test');
	await goToAccount(page);
	await expect(page).toHaveURL(/\/account\/billing$/);
});

test('[NAV-09] navigating emits no mutating or off-origin requests', async ({
	page,
	context
}, testInfo) => {
	await mockLibrary(page, 200, []);
	await mockAccountApis(page);
	const origin = new URL(testInfo.project.use?.baseURL ?? 'http://localhost:4173').origin;
	const seen: string[] = [];
	const mutations: string[] = [];
	const external: string[] = [];
	context.on('request', (request) => {
		const entry = `${request.method()} ${request.url()}`;
		seen.push(entry);
		if (!['GET', 'HEAD', 'OPTIONS'].includes(request.method())) mutations.push(entry);
		if (new URL(request.url()).origin !== origin) external.push(entry);
	});
	try {
		// App-route start (the new shell's `/` is the public landing).
		// Typing into the shell search field is deliberately NOT exercised
		// here: search-as-you-type fetches are search traffic, not
		// navigation; this case pins link/menu navigation only.
		await page.goto('/library');
		await expectShellPresent(page, '/library');
		await goToAccount(page);
		await expect(page).toHaveURL(/\/account/);
		await libraryDestinationLink(page).click();
		await expect(page).toHaveURL(/\/library$/);
	} finally {
		await testInfo.attach('shell-navigation-network', {
			body: JSON.stringify({ mutations, external, seen }, null, 2),
			contentType: 'application/json'
		});
	}
	expect(
		mutations,
		`expected shell navigation to send zero mutating requests, saw: ${mutations.join('; ')}. ` +
			'Builder: navigation must never upload, process or post anything.'
	).toEqual([]);
	expect(
		external,
		`expected shell navigation to stay same-origin, saw: ${external.join('; ')}. ` +
			'Builder: the shell calls no backend or third party by itself.'
	).toEqual([]);
});

test('[NAV-12] account subnav keeps working alongside the shell nav', async ({ page }) => {
	await mockAccountApis(page);
	await page.goto('/account/billing');
	const subnav = page.getByRole('navigation', { name: 'Account', exact: true });
	await expect(
		subnav,
		'expected the existing account subnav on /account/billing. Builder: leave it untouched.'
	).toBeVisible();
	await expectShellPresent(page, '/account/billing');
	await expectCurrentDestination(page, '/account/billing', 'Account');

	await subnav.getByRole('link', { name: 'Security' }).click();
	await expect(page).toHaveURL(/\/account\/security$/);
	await expect(subnav.getByRole('link', { name: 'Security' })).toHaveAttribute(
		'aria-current',
		'page'
	);
	await expect(subnav.locator('[aria-current="page"]')).toHaveCount(1);
	await expectCurrentDestination(page, '/account/security (client nav)', 'Account');
});

test('[NAV-14] paywall upgrade navigation keeps the shell and a sane focus target', async ({
	page
}) => {
	await page.route('**/v1/me/subscription', (route) =>
		route.fulfill({
			status: 429,
			headers: { 'content-type': 'application/json', 'Retry-After': '0' },
			body: JSON.stringify({ code: 'rate_limited' })
		})
	);
	await page.route('**/v1/me/usage', (route) =>
		route.fulfill({
			status: 500,
			contentType: 'application/json',
			body: JSON.stringify({ code: 'internal' })
		})
	);
	await page.goto('/account/billing');
	const dialog = page.getByRole('dialog');
	await expect(dialog).toBeVisible();
	await expectShellPresent(page, '/account/billing with paywall');

	await dialog.getByRole('link', { name: 'Upgrade your plan', exact: true }).click();
	await expect(page).toHaveURL(/\/pricing$/);
	await expect(
		page.getByRole('dialog'),
		'expected the paywall dialog gone after Upgrade navigation. Builder: keep upgrade behavior.'
	).toHaveCount(0);
	await expect(
		page.getByRole('main'),
		'expected focus on the destination main after Upgrade navigation. ' +
			'Builder: preserve the after-navigate focus restoration.'
	).toBeFocused();
	await expectShellChrome(page, '/pricing after upgrade');
	await expectCurrentDestination(page, '/pricing after upgrade', null);
});

// ════════════════════════════════════════════════════════════════════════
// v2 contract — the app-shell redesign (design spec v1).
//
// Every test below is `test.fixme` on purpose: it pins UI that does not
// exist yet, and the file header's ACTIVATION step removes `.fixme` in
// the PR that builds that UI. Two gates:
//   [gate: app shell]  — activates with the three-pane/mobile shell build
//   [gate: player bar] — activates when the custom player bar replaces
//                        the native audio controls and graduates the
//                        demo player logic to the real player
// ════════════════════════════════════════════════════════════════════════

const PLAYABLE_ITEMS = [1, 2, 3].map((index) => ({
	id: `nav-play-${index}`,
	title: `Shell Song ${index}`,
	artist: 'Shell Band',
	// Both stream-url spellings: the fixture only needs the field the
	// graduated player reads; the other is ignored extra JSON.
	streamUrl: '/api/demo/audio',
	stream_url: '/api/demo/audio'
}));

// [gate: app shell]
test('[NAV-02a v2] direct load marks Home, Search and Your Library by route segment', async ({
	page
}) => {
	await mockLibrary(page, 200, []);
	await mockAccountApis(page);
	const cases: Array<readonly [string, Destination]> = [
		['/home', 'Home'],
		['/search', 'Search'],
		['/search/shell%20band', 'Search'],
		['/library', 'Library'],
		['/library/liked', 'Library'],
		['/library/recent', 'Library']
	];
	for (const [path, destination] of cases) {
		await page.goto(path);
		await expectShellPresent(page, path);
		await expectCurrentDestination(page, path, destination);
	}
});

// [gate: app shell]
test('[NAV-02b v2] account and settings pages mark the account-menu entry, not the rail', async ({
	page
}) => {
	await mockLibrary(page, 200, []);
	await mockAccountApis(page);
	for (const path of ['/account/billing', '/account/security']) {
		await page.goto(path);
		await expectShellPresent(page, path);
		await expectCurrentDestination(page, path, 'Account');
	}
	await page.goto('/settings');
	await expectShellPresent(page, '/settings');
	await expectCurrentDestination(page, '/settings', 'Settings');
});

// [gate: app shell]
test('[NAV-02c v2] entity and look-alike routes mark no primary destination', async ({
	page
}) => {
	await mockLibrary(page, 200, []);
	await mockAccountApis(page);
	// Entity routes: shell present, no primary marker (context is shown by
	// the page itself, not by lighting a destination).
	for (const path of ['/album/abc', '/artist/abc', '/playlist/abc', '/track/abc']) {
		await page.goto(path);
		await expectShellPresent(page, path);
		await expectCurrentDestination(page, path, null);
	}
	// Boundary look-alikes: never a marker, whatever shell the error page uses.
	for (const path of ['/library2', '/searchfoo', '/home2', '/accountant']) {
		await page.goto(path);
		await expectCurrentDestination(page, path, null);
	}
});

// [gate: player bar]
test.fixme('[NAV-03b v2] playback state survives client-side navigation', async ({ page }) => {
	await mockLibrary(page, 200, PLAYABLE_ITEMS);
	await page.goto('/library');
	await page.getByTestId('library-item').first().click();
	const player = page.getByTestId('audio-player');
	await expect(
		page.getByTestId('now-playing'),
		'expected the player bar to show the selected track'
	).toContainText('Shell Song 1', { timeout: PRESENCE_TIMEOUT });

	const state = () =>
		player.evaluate((element) => {
			const audio = element as HTMLAudioElement & { __navMark?: string };
			return { time: audio.currentTime, paused: audio.paused, mark: audio.__navMark ?? null };
		});
	if ((await state()).paused) {
		await page.getByTestId('player-play-pause').click();
	}
	await expect
		.poll(async () => (await state()).time, {
			timeout: 10_000,
			message: 'expected playback to advance before navigating away'
		})
		.toBeGreaterThan(0);
	await page.getByTestId('player-play-pause').click();
	await expect.poll(async () => (await state()).paused).toBe(true);
	await player.evaluate((element) => {
		(element as HTMLAudioElement & { __navMark?: string }).__navMark = 'same-element';
	});
	const pausedAt = (await state()).time;

	await homeDestinationLink(page).click();
	await expect(page).toHaveURL(/\/home$/);
	await expect(
		page.getByTestId('player-bar'),
		'expected the player bar to persist across client navigation. ' +
			'Builder: the player lives in the shell, not in the routed page.'
	).toBeVisible();
	await libraryDestinationLink(page).click();
	await expect(page).toHaveURL(/\/library$/);

	const after = await state();
	expect(
		after.mark,
		'expected the SAME <audio> element after navigating away and back (no remount). ' +
			'Builder: keep one audio element in the shell for the whole session.'
	).toBe('same-element');
	expect(
		Math.abs(after.time - pausedAt),
		`expected the paused position to survive navigation (was ${pausedAt}, now ${after.time})`
	).toBeLessThanOrEqual(0.25);
	await expect(page.getByTestId('now-playing')).toContainText('Shell Song 1');
});

// [gate: app shell]
for (const width of [1280, 390]) {
	test(`[NAV-04 v2 ${width}px] skip link moves keyboard focus to the page main`, async ({
		page
	}) => {
		await page.setViewportSize({ width, height: 800 });
		await mockLibrary(page, 200, []);
		await mockAccountApis(page);
		for (const path of ['/home', '/library', '/account/billing']) {
			await page.goto(path);
			await expect(
				skipLink(page),
				`expected a "Skip to content" link on ${path} at ${width}px. ${SHELL_BUILDER}`
			).toHaveCount(1, { timeout: PRESENCE_TIMEOUT });
			await page.keyboard.press('Tab');
			await expect(
				skipLink(page),
				`expected the first Tab stop on ${path} at ${width}px to be the skip link. ` +
					'Builder: put the skip link first in DOM order.'
			).toBeFocused();
			await expectSkipLinkRevealed(page, `${path} at ${width}px`);
			await page.keyboard.press('Enter');
			const main = page.getByRole('main');
			await expect(
				main,
				`expected activating the skip link on ${path} at ${width}px to focus the page main.`
			).toBeFocused();
			await expect(page.locator('main')).toHaveCount(1);
			await expect(page.locator('main main')).toHaveCount(0);
		}
	});
}

// [gate: player bar]
test.fixme('[NAV-06 v2 1280px] transport buttons show a visible focus ring', async ({ page }, testInfo) => {
	await page.setViewportSize({ width: 1280, height: 800 });
	await mockLibrary(page, 200, PLAYABLE_ITEMS);
	await page.goto('/library');
	await page.getByTestId('library-item').first().click();
	const playPause = page.getByTestId('player-play-pause');
	await expect(playPause).toBeVisible({ timeout: PRESENCE_TIMEOUT });
	expect(await tabUntilFocused(page, playPause, 80)).toBe(true);
	const ring = await playPause.evaluate((element) => {
		const style = getComputedStyle(element);
		return { focusVisible: element.matches(':focus-visible'), outlineStyle: style.outlineStyle };
	});
	expect(ring.focusVisible, 'expected :focus-visible on the focused transport button').toBe(true);
	expect(ring.outlineStyle, 'expected a visible outline on the focused transport button').not.toBe('none');
	await page.screenshot({ path: testInfo.outputPath('shell-focus-play-pause-1280.png') });
});

invitedLibraryTest('[NAV-15 v2] Library keyboard controls work with the shell present', async ({
	page,
	origin
}) => {
	const first = { id: '00000000-0000-4000-8000-000000000001', title: 'Shell Song 1', duration_ms: 14_000 };
	const second = { id: '00000000-0000-4000-8000-000000000002', title: 'Shell Song 2', duration_ms: 14_000 };
	const tracks = [first, second];
	const { library, player: playerHooks } = PRIVATE_MUSIC;
	const fixture = await mockInvitedLibraryPlayback(page, origin, {
		libraryItems: () => tracks,
		playableTrackId: (id) => tracks.find((track) => track.id === id)?.id,
		audio: privateStagingAudio().find(({ file }) => file === 'tone-a.flac')!.body
	});
	await fixture.signIn();
	await page.goto(origin + library.path);
	await expectShellPresent(page, library.path);

	const main = page.getByRole('main');
	for (const track of tracks) {
		await main.getByRole('button', { name: track.title, exact: true }).click();
	}
	const current = page.locator(playerHooks.currentQueueItem);
	await expect(page.getByTestId(playerHooks.queueItem)).toHaveCount(2);
	await expect(current).toHaveAttribute(playerHooks.queueId, first.id);

	const player = page.getByRole('region', { name: 'Player', exact: true });
	const audio = player.getByTestId(playerHooks.audio);
	const pause = player.getByRole('button', { name: 'Pause', exact: true });
	await player.getByRole('button', { name: 'Play', exact: true }).click();
	await expect.poll(() => audio.evaluate((element: HTMLAudioElement) => element.currentTime))
		.toBeGreaterThan(0);
	await expect(audio).toHaveAttribute('src', fixture.mediaPath(first.id));

	const libraryLink = libraryDestinationLink(page);
	const shortcuts = page.getByRole('dialog', { name: 'Keyboard shortcuts', exact: true });
	await libraryLink.focus();
	await expect(libraryLink).toBeFocused();
	await page.keyboard.press('n');
	await page.keyboard.press('k');
	await page.keyboard.press('?');
	await expect(libraryLink).toBeFocused();
	await expect(current).toHaveAttribute(playerHooks.queueId, first.id);
	await expect(pause).toBeVisible();
	await expect(shortcuts).toBeHidden();

	const search = page.getByTestId('shell-topbar').getByRole('searchbox', { name: 'Search', exact: true });
	await search.focus();
	await expect(search).toBeFocused();
	await page.keyboard.press('n');
	await page.keyboard.press('k');
	await expect(search).toHaveValue('nk');
	await expect(current).toHaveAttribute(playerHooks.queueId, first.id);
	await expect(pause).toBeVisible();

	await pause.focus();
	await expect(pause).toBeFocused();
	await page.keyboard.press('?');
	await expect(shortcuts).toBeVisible();
	await expect(shortcuts.getByRole('button', { name: 'Close', exact: true })).toBeFocused();
	await page.keyboard.press('Escape');
	await expect(shortcuts).toBeHidden();
	await expect(pause).toBeFocused();

	const next = page.getByTestId(playerHooks.next);
	await next.focus();
	await expect(next).toBeFocused();
	await page.keyboard.press('Enter');
	await expect(current).toHaveAttribute(playerHooks.queueId, second.id);
	const secondSource = fixture.mediaPath(second.id);
	await expect(audio).toHaveAttribute('src', secondSource);
	await expect.poll(() => audio.evaluate((element: HTMLAudioElement, source) =>
		element.currentSrc === source && !element.paused && element.currentTime > 0.2,
		origin + secondSource
	)).toBe(true);
});

// [gate: app shell]
test('[NAV-17 v2] no identity in always-visible chrome and sign-in recovery keeps', async ({
	page
}) => {
	await mockLibrary(page, 200, []);
	await page.goto('/library');
	await expectShellPresent(page, '/library');
	// The app shell is the signed-in surface and an account menu is
	// expected — but no email/identity text, and no sign-out control,
	// in the always-visible chrome (menu closed).
	const topbarText = await page.getByTestId('shell-topbar').innerText();
	expect(
		topbarText,
		'expected no email address in the always-visible top bar. ' +
			'Builder: the account affordance is an initial/avatar + "Account menu" name only.'
	).not.toContain('@');
	await expect(
		page.getByRole('button', { name: /sign[ -]?out/i }),
		'expected no visible sign-out control while the account menu is closed'
	).toHaveCount(0);
	await expect(accountMenuButton(page)).toBeVisible();

	await mockLibrary(page, 401, { error: 'unauthorized' });
	await page.goto('/library');
	const signIn = page.getByRole('link', { name: 'Sign in', exact: true });
	await expect(
		signIn,
		'expected the existing 401 sign-in recovery on /library. Builder: keep route auth behavior.'
	).toBeVisible();
	await expect(signIn).toHaveAttribute('href', '/login');
	await expectShellPresent(page, 'signed-out /library');
});

// [gate: player bar]
test.fixme('[NAV-19 v2] player bar exposes the custom-transport hooks', async ({ page }) => {
	await mockLibrary(page, 200, PLAYABLE_ITEMS);
	await page.goto('/library');
	await page.getByTestId('library-item').first().click();

	await expect(
		page.getByTestId('player-bar'),
		`expected the persistent player bar after selecting a track. ${SHELL_BUILDER}`
	).toBeVisible({ timeout: PRESENCE_TIMEOUT });
	const audio = page.getByTestId('audio-player');
	await expect(audio, 'expected the real <audio> element to keep the audio-player hook').toHaveCount(1);
	const hasControls = await audio.evaluate((element) => (element as HTMLAudioElement).controls);
	expect(
		hasControls,
		'expected NO native controls on the audio element (the custom bar replaces them). ' +
			'Builder: render <audio> without `controls`; transport lives in the player bar.'
	).toBe(false);

	const seek = page.getByTestId('player-seek');
	await expect(seek, 'expected the custom seek slider hook').toBeVisible();
	const seekTag = await seek.evaluate((element) => ({
		tag: element.tagName,
		type: element.getAttribute('type'),
		role: element.getAttribute('role')
	}));
	expect(
		seekTag.tag === 'INPUT' && seekTag.type === 'range',
		`expected player-seek to be a native range input (slider semantics), got ${JSON.stringify(seekTag)}`
	).toBe(true);

	await expect(page.getByTestId('player-play-pause')).toBeVisible();
	await expect(
		page.getByTestId('player-play-pause'),
		'expected the play/pause button to be named by its action'
	).toHaveAccessibleName(/play|pause/i);
	await expect(page.getByTestId('player-next'), 'expected the Next transport hook').toBeVisible();
	await expect(page.getByTestId('now-playing')).toContainText('Shell Song 1');
	// Never two usage meters (rail strip XOR page panel).
	await expect(page.getByTestId('usage-meter')).toHaveCount(1);
});
