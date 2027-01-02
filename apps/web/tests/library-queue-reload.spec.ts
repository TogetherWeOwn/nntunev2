import { expect, type Page } from '@playwright/test';
import { libraryAudioUrl } from './helpers/library-test-audio.js';
import { nextButton, openQueue, queueClick, queueSong } from './helpers/library-page.js';
import { test as armed } from './helpers/private-music-fixture.js';
import { routeOnce } from './helpers/route-once.js';

const test = armed.extend({ baseURL: async ({ origin }, use) => use(origin) });
const sessionA = 'A'.repeat(43);
const sessionB = 'E'.repeat(43);
const queuePrefix = 'nntune.library.queue.v1.';
const secondTrackAudio = libraryAudioUrl('second');
const catalogue = [
	{ id: 'first', title: 'First Song' },
	{ id: 'second', title: 'Second Song', streamUrl: secondTrackAudio },
	{ id: 'third', title: 'Third Song' }
];
const queueRows = (page: Page) => page.getByTestId('queue-item');
const currentRow = (page: Page) => page.locator('[data-testid="queue-item"][aria-current="true"]');
const nowPlaying = (page: Page) => page.getByTestId('library-now-playing');
const listings = (page: Page) => page.getByTestId('library-item');
const libraryRow = (page: Page, id: string) => page.locator(`[data-testid="library-item"][data-id="${id}"]`);
const deferred = () => Promise.withResolvers<void>();
const storedQueue = (page: Page) => page.evaluate(
	(prefix) => Object.keys(sessionStorage).filter((key) => key.startsWith(prefix))
		.map((key) => JSON.parse(sessionStorage.getItem(key)!)), queuePrefix
);

async function mockLibrary(page: Page) {
	let binding = sessionA;
	await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: { session_binding: binding } }));
	await page.route('**/api/library', (route) => route.fulfill({
		headers: { 'x-nntune-session-binding': binding }, json: catalogue
	}));
	return { replaceAccount() { binding = sessionB; } };
}

// The player and Library can ask in either order. Hold both until the test allows verification.
async function pauseVerification(page: Page) {
	const started = deferred(), release = deferred();
	await page.route('**/v1/me/likes/session', async (route) => {
		started.resolve();
		await release.promise;
		await route.fallback();
	});
	return { verifying: started.promise, resume: release.resolve };
}

async function addTracks(page: Page) {
	await page.goto('/library/tracks');
	await expect(listings(page)).toHaveCount(catalogue.length);
	for (const { id } of catalogue) await queueSong(libraryRow(page, id));
	await expect(queueRows(page)).toHaveCount(3);
}

test('Library restores arranged order and selection only after authorization', async ({ page }) => {
	const playback: string[] = [];
	await page.route((url) => url.pathname.startsWith('/v1/plays/') || url.pathname === secondTrackAudio, (route) => {
		playback.push(new URL(route.request().url()).pathname);
		return route.abort();
	});
	await mockLibrary(page);
	await addTracks(page);
	await queueClick(page.getByRole('button', { name: 'Move Third Song up', exact: true }));
	await queueClick(page.getByRole('button', { name: 'Remove First Song from queue', exact: true }));
	await expect(queueRows(page)).toHaveText([/Third Song/, /Second Song/]);
	await nextButton(page).click();
	await expect(currentRow(page)).toHaveAttribute('data-track-id', 'second');
	expect(await storedQueue(page)).toEqual([{ orderIds: ['third', 'second'], currentId: 'second' }]);

	const { verifying, resume: release } = await pauseVerification(page);
	await page.addInitScript(() => {
		const play = HTMLMediaElement.prototype.play;
		HTMLMediaElement.prototype.play = function () {
			document.documentElement.dataset.playCalled = 'true';
			return play.call(this);
		};
	});
	playback.length = 0;
	await page.reload();
	await verifying;
	try {
		await expect(nowPlaying(page)).toHaveCount(0);
	} finally {
		release();
	}
	await expect(listings(page)).toHaveCount(catalogue.length);
	await openQueue(page);
	await expect(queueRows(page)).toHaveText([/Second Song/]);
	await expect(currentRow(page)).toHaveAttribute('data-track-id', 'second');
	expect(await storedQueue(page)).toEqual([{ orderIds: ['third', 'second'], currentId: 'second' }]);
	await expect(page.locator('audio[src], video[src], source[src]')).toHaveCount(0);
	await expect(page.locator('html')).not.toHaveAttribute('data-play-called', 'true');
	expect(playback).toEqual([]);

	await page.getByRole('button', { name: 'Clear queue', exact: true }).click();
	await page.getByRole('button', { name: 'Yes, clear queue', exact: true }).click();
	expect(await storedQueue(page)).toEqual([{ orderIds: [], currentId: null }]);
	await page.reload();
	await expect(listings(page)).toHaveCount(catalogue.length);
	await expect(nowPlaying(page)).toHaveCount(0);
});

test('share verification preserves a pending route navigation and consumes the Library entry', async ({ page }) => {
	await checkShareReload(page, 'normal');
});

test('reloading while Back is loading a consumed share keeps the selected song', async ({ page }) => {
	await checkShareReload(page, 'pending');
});

for (const direction of ['Back', 'Forward'] as const) {
	test(`reloading during ${direction} keeps the selected song without navigation entries`, async ({ page }) => {
		await page.addInitScript(() => Object.defineProperty(window, 'navigation', { value: undefined }));
		await checkShareReload(page, 'pending', direction);
	});
}

async function checkShareReload(page: Page, timing: 'normal' | 'pending', direction: 'Back' | 'Forward' = 'Back') {
	await mockLibrary(page);
	const { verifying, resume: releaseVerification } = await pauseVerification(page);
	const loadingDestination = deferred(), releaseDestination = deferred();
	await page.route('**/v1/me/subscription', async (route) => {
		loadingDestination.resolve();
		await releaseDestination.promise;
		await route.fulfill({ json: {} });
	});

	const link = '/library/tracks?track=first&t=0';
	try {
		await page.goto(link);
		await verifying;
		await expect(nowPlaying(page)).toHaveCount(0);
		await page.evaluate(() => {
			const link = document.createElement('a');
			link.href = '/account/security';
			link.dataset.sveltekitPreloadData = 'false';
			link.textContent = 'Open account security';
			document.body.append(link);
		});
		await page.getByRole('link', { name: 'Open account security', exact: true }).click();
		await loadingDestination.promise;
		releaseVerification();
		await openQueue(page);
		await expect(currentRow(page)).toHaveAttribute('data-track-id', 'first');
		await expect(page).toHaveURL(link);
		await queueSong(libraryRow(page, 'third'));
		await nextButton(page).click();
		await expect(currentRow(page)).toHaveAttribute('data-track-id', 'third');
	} finally {
		releaseVerification();
		releaseDestination.resolve();
	}
	await expect(page).toHaveURL('/account/security');
	await expect(page.getByRole('heading', { name: 'Account security' })).toBeVisible();
	if (direction === 'Forward') {
		// A new entry for the identical URL should select first exactly once.
		await page.evaluate((href) => {
			const anchor = document.createElement('a');
			anchor.href = href;
			document.body.append(anchor);
			anchor.click();
		}, link);
		await expect(page).toHaveURL(link);
		await expect(currentRow(page)).toHaveAttribute('data-track-id', 'first');
		await nextButton(page).click();
		await expect(currentRow(page)).toHaveAttribute('data-track-id', 'third');
		await page.goBack();
		await expect(page.getByRole('heading', { name: 'Account security' })).toBeVisible();
	}
	const loadingLibrary = deferred(), releaseLibrary = deferred();
	if (timing === 'pending') {
		await routeOnce(page, (url) => url.pathname === '/library/tracks/__data.json', async (route) => {
			loadingLibrary.resolve();
			await releaseLibrary.promise;
			await route.continue();
		});
	}
	try {
		if (direction === 'Forward') await page.goForward();
		else await page.goBack();
		await expect(page).toHaveURL(link);
		if (timing === 'normal') {
			// The URL changes before SvelteKit restores the entry. The player persists across both pages.
			await expect(listings(page)).toHaveCount(catalogue.length);
		}
		await expect(currentRow(page)).toHaveAttribute('data-track-id', 'third');
		if (timing === 'pending') {
			await loadingLibrary.promise;
		} else {
			// The player persists across pages, so wait for the listings to confirm history restoration.
			await expect(listings(page)).toHaveCount(catalogue.length);
			await expect(currentRow(page)).toHaveAttribute('data-track-id', 'third');
		}
		await page.reload();
	} finally {
		releaseLibrary.resolve();
	}
	await expect(listings(page)).toHaveCount(catalogue.length);
	await openQueue(page);
	await expect(currentRow(page)).toHaveAttribute('data-track-id', 'third');
	expect(await storedQueue(page)).toEqual([{ orderIds: ['first', 'third'], currentId: 'third' }]);
}

test('a failed catalogue load leaves the saved queue unread until Retry', async ({ page }) => {
	await mockLibrary(page);
	await addTracks(page);
	await routeOnce(page, '**/api/library', (route) => route.fulfill({ status: 503 }));
	await page.reload();
	await expect(page.getByRole('alert')).toContainText('Library is not reachable');
	await expect(nowPlaying(page)).toHaveCount(0);
	expect(await storedQueue(page)).toHaveLength(1);
	await page.getByRole('button', { name: 'Retry', exact: true }).click();
	await openQueue(page);
	await expect(queueRows(page)).toHaveCount(3);
});

test('Library discards saved IDs on an account replacement with overlapping tracks', async ({ page }) => {
	const { replaceAccount } = await mockLibrary(page);
	await addTracks(page);
	expect(await storedQueue(page)).toHaveLength(1);
	replaceAccount();
	await page.reload();
	await expect(page.getByRole('alert')).toContainText('Your session changed');
	expect(await storedQueue(page)).toEqual([]);
	await page.getByRole('button', { name: 'Retry', exact: true }).click();
	await expect(listings(page)).toHaveCount(catalogue.length);
	await expect(nowPlaying(page)).toHaveCount(0);
	await queueSong(libraryRow(page, 'second'));
	expect(await storedQueue(page)).toEqual([{ orderIds: ['second'], currentId: 'second' }]);
});

test('logout clears queues in both tabs while a Library reload is pending', async ({ page, context }) => {
	await mockLibrary(page);
	await addTracks(page);
	const other = await context.newPage();
	await mockLibrary(other);
	await addTracks(other);
	expect(await storedQueue(other)).toHaveLength(1);

	const requested = deferred(), release = deferred();
	await routeOnce(page, '**/api/library', async (route) => {
		requested.resolve();
		await release.promise;
		await route.fulfill({ headers: { 'x-nntune-session-binding': sessionA }, json: catalogue });
	});
	await page.reload();
	await requested.promise;
	try {
		await other.route('**/v1/session/logout', (route) => route.fulfill({ json: { ok: true } }));
		await other.getByRole('button', { name: 'Account menu' }).click();
		await other.getByRole('menuitem', { name: 'Sign out', exact: true }).click();
		await expect(other).toHaveURL(/\/login$/);
		await expect(page.getByRole('alert')).toContainText('Your session changed');
		expect(await storedQueue(other)).toEqual([]);
		expect(await storedQueue(page)).toEqual([]);
	} finally {
		release.resolve();
	}
	await page.getByRole('button', { name: 'Retry', exact: true }).click();
	await expect(listings(page)).toHaveCount(catalogue.length);
	await expect(nowPlaying(page)).toHaveCount(0);
	expect(await storedQueue(page)).toEqual([]);
});

test('a cross-tab auth generation change invalidates a saved queue', async ({ page, context }) => {
	await mockLibrary(page);
	await addTracks(page);
	expect(await storedQueue(page)).toHaveLength(1);
	const other = await context.newPage();
	await other.goto(new URL('/login', page.url()).href);
	await other.evaluate(() => localStorage.setItem('nntune.auth.generation.v1', crypto.randomUUID()));
	await expect.poll(() => storedQueue(page)).toEqual([]);
	await page.reload();
	await expect(listings(page)).toHaveCount(catalogue.length);
	await expect(nowPlaying(page)).toHaveCount(0);
});

test('Library restores the selected copy of a repeated song', async ({ page }) => {
	await mockLibrary(page);
	await addTracks(page);
	const saved = { orderIds: ['first', 'second', 'first'], currentId: 'first', currentIndex: 2 };
	await page.evaluate(({ prefix, saved }) => {
		const key = Object.keys(sessionStorage).find((key) => key.startsWith(prefix))!;
		sessionStorage.setItem(key, JSON.stringify(saved));
	}, { prefix: queuePrefix, saved });
	await page.reload();
	await expect(listings(page)).toHaveCount(catalogue.length);
	await openQueue(page);
	await expect(queueRows(page)).toHaveText([/First Song/]);
	await expect(currentRow(page)).toHaveAttribute('data-track-id', 'first');
	expect(await storedQueue(page)).toEqual([saved]);
});

for (const [kind, raw] of [
	['invalid JSON', '['],
	['invalid current ID', '{"orderIds":["first"],"currentId":12}'],
	['invalid repeated ID', '{"orderIds":["first","first",null],"currentId":"first"}'],
	['stale IDs', '{"orderIds":["first","missing"],"currentId":"first"}'],
	['oversized JSON', `{"orderIds":["first"],"currentId":"first"}${' '.repeat(65_536)}`]
] as const) {
	test(`Library discards ${kind} without filling the queue`, async ({ page }) => {
		await mockLibrary(page);
		await addTracks(page);
		await page.evaluate(({ prefix, raw }) => {
			const key = Object.keys(sessionStorage).find((key) => key.startsWith(prefix))!;
			sessionStorage.setItem(key, raw);
		}, { prefix: queuePrefix, raw });
		await page.reload();
		await expect(listings(page)).toHaveCount(catalogue.length);
		await expect(nowPlaying(page)).toHaveCount(0);
		expect(await storedQueue(page)).toEqual([]);
		await queueSong(libraryRow(page, 'second'));
		await expect(currentRow(page)).toHaveAttribute('data-track-id', 'second');
	});
}

test('a refused storage write keeps the live queue usable and preserves the last saved queue', async ({ page }) => {
	await mockLibrary(page);
	await addTracks(page);
	const lastSavedQueue = [{ orderIds: ['first', 'second', 'third'], currentId: 'first' }];
	expect(await storedQueue(page)).toEqual(lastSavedQueue);
	await page.evaluate((prefix) => {
		const setItem = Storage.prototype.setItem;
		Storage.prototype.setItem = function (key, value) {
			if (this === sessionStorage && key.startsWith(prefix)) throw new DOMException('Full', 'QuotaExceededError');
			return setItem.call(this, key, value);
		};
	}, queuePrefix);
	await nextButton(page).click();
	await expect(currentRow(page)).toHaveAttribute('data-track-id', 'second');
	expect(await storedQueue(page)).toEqual(lastSavedQueue);
	await page.reload();
	await expect(listings(page)).toHaveCount(catalogue.length);
	await openQueue(page);
	await expect(currentRow(page)).toHaveAttribute('data-track-id', 'first');
	await expect(queueRows(page)).toHaveText([/First Song/, /Second Song/, /Third Song/]);
});
