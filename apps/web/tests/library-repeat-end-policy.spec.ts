import { expect, test, type Page } from '@playwright/test';
import { expectRepeat, nextButton, queueClick, queueSong, setRepeat } from './helpers/library-page.js';

/**
 * What the player bar's repeat button (off, queue, one) does when a track ends
 * naturally on New on NNTune. All API and media traffic is synthetic: `play`
 * is stubbed and `ended` is dispatched by hand.
 *
 * Off advances then stops truthfully at the queue end, One replays the current
 * track from zero, Queue wraps to the first track. A manual pause, a stale or
 * detached `ended` and a stop never advance, explicit Next stays clamped, the
 * native `loop` stays off, and each automatic advance makes one short polite
 * announcement. `library-repeat-lifecycle.spec.ts` covers native settings,
 * pending autoplay and persisted-mode corruption.
 */

const ITEMS = [
	{ id: 'lib-coral', title: 'Coral Night', artist: 'Mira', streamUrl: '/test-audio/lib-coral' },
	{ id: 'lib-pine', title: 'Pine Morning', artist: 'North', streamUrl: '/test-audio/lib-pine' },
	{ id: 'lib-ember', title: 'Ember Line', artist: 'East', streamUrl: '/test-audio/lib-ember' }
];
const MODES = ['off', 'one', 'queue'] as const;

type Plays = { src: string | null; time: number }[];

async function openLibrary(page: Page, library: { current: unknown[] } = { current: ITEMS }) {
	await page.route('**/api/library', (route) => route.fulfill({ json: library.current }));
	await page.route('**/test-audio/**', () => {});
	await page.addInitScript(() => {
		const plays: Plays = [];
		Object.assign(window, { __plays: plays });
		HTMLMediaElement.prototype.play = function () {
			plays.push({ src: this.getAttribute('src'), time: this.currentTime });
			Object.defineProperty(this, 'paused', { value: false, configurable: true });
			Object.defineProperty(this, 'ended', { value: false, configurable: true });
			this.dispatchEvent(new Event('play'));
			this.dispatchEvent(new Event('playing'));
			return Promise.resolve();
		};
		HTMLMediaElement.prototype.pause = function () {
			Object.defineProperty(this, 'paused', { value: true, configurable: true });
			this.dispatchEvent(new Event('pause'));
		};
	});
	await page.goto('/library/tracks');
	await expect(page.getByTestId('library-item')).toHaveCount(library.current.length);
}

/** Queues songs in order; the first one becomes the current track. */
async function enqueue(page: Page, ids = ITEMS.map((item) => item.id)) {
	for (const id of ids) await queueSong(page.locator(`[data-testid="library-item"][data-id="${id}"]`));
	await expect(page.getByTestId('queue-item')).toHaveCount(ids.length);
}

const audio = (page: Page) => page.getByTestId('audio-player');
const plays = (page: Page) => page.evaluate(() => (window as unknown as { __plays: Plays }).__plays);
const playCount = (page: Page) => plays(page).then((requests) => requests.length);
const nowPlaying = (page: Page) => page.getByTestId('now-playing');

/** Shell queue rows run from the current track to the end. */
const queueOrder = (page: Page) =>
	page.getByTestId('queue-item').evaluateAll((rows) => rows.map((row) => row.getAttribute('data-track-id')));

async function playCurrent(page: Page) {
	const before = await playCount(page);
	await audio(page).evaluate((element) => void (element as HTMLMediaElement).play());
	await expect.poll(() => playCount(page)).toBe(before + 1);
}

async function fireEnded(page: Page, state: 'completed' | 'stale' = 'completed') {
	await audio(page).evaluate((element, completed) => {
		Object.defineProperty(element, 'paused', { value: true, configurable: true });
		Object.defineProperty(element, 'ended', { value: completed, configurable: true });
		if (completed) element.dispatchEvent(new Event('pause'));
		element.dispatchEvent(new Event('ended'));
	}, state === 'completed');
}

/** Two frames let synchronous handlers and Svelte effects run before asserting that nothing happened. */
const settle = (page: Page) =>
	page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));

async function expectAnnouncement(page: Page, title: string) {
	const announcement = page.getByTestId('queue-announcement');
	await expect(announcement).toContainText(title);
	await expect(announcement).toHaveAttribute('role', 'status');
	expect(((await announcement.textContent()) ?? '').length).toBeLessThanOrEqual(140);
}

async function expectSilent(page: Page) {
	await settle(page);
	await expect(page.getByTestId('queue-announcement')).toHaveText('');
}

test('repeat starts Off, cycles Off, Queue, One and survives a reload', async ({ page }) => {
	await openLibrary(page);
	await enqueue(page);
	await expectRepeat(page, 'off');
	for (const mode of ['queue', 'one', 'off'] as const) await setRepeat(page, mode);
	await setRepeat(page, 'queue');
	await page.reload();
	await expect(page.getByTestId('library-item')).toHaveCount(ITEMS.length);
	await enqueue(page);
	await expectRepeat(page, 'queue');
});

test('Off advances mid-queue from zero with one announcement and no native loop', async ({ page }) => {
	await openLibrary(page);
	await enqueue(page);
	await playCurrent(page);
	await audio(page).evaluate((element) => void ((element as HTMLMediaElement).currentTime = 23));
	await fireEnded(page);
	await expect(nowPlaying(page)).toContainText('Pine Morning');
	await expect(audio(page)).toHaveAttribute('src', ITEMS[1]!.streamUrl);
	await expect.poll(() => playCount(page)).toBe(2);
	expect((await plays(page))[1]).toEqual({ src: ITEMS[1]!.streamUrl, time: 0 });
	expect(await queueOrder(page)).toEqual(['lib-pine', 'lib-ember']);
	await expectAnnouncement(page, 'Pine Morning');
	expect(await audio(page).evaluate((element) => ({ loop: (element as HTMLMediaElement).loop, attr: element.getAttribute('loop') })))
		.toEqual({ loop: false, attr: null });
});

for (const [name, ids] of [['the tail', ['lib-coral', 'lib-pine']], ['a singleton', ['lib-pine']]] as const) {
	test(`Off stops truthfully at ${name}, and stale or repeated ends stay inert`, async ({ page }) => {
		await openLibrary(page);
		await enqueue(page, [...ids]);
		if (ids.length > 1) await nextButton(page).click();
		await expect(nowPlaying(page)).toContainText('Pine Morning');
		await playCurrent(page);
		await fireEnded(page);
		await settle(page);
		await fireEnded(page, 'stale');
		await fireEnded(page);
		await settle(page);
		expect(await playCount(page)).toBe(1);
		await expect(nowPlaying(page)).toContainText('Pine Morning');
		expect(await queueOrder(page)).toEqual(['lib-pine']);
		await expectSilent(page);
	});
}

test('One replays the current track from zero without advancing', async ({ page }) => {
	await openLibrary(page);
	await enqueue(page);
	await setRepeat(page, 'one');
	await playCurrent(page);
	await audio(page).evaluate((element) => void ((element as HTMLMediaElement).currentTime = 19));
	await fireEnded(page);
	await expect.poll(() => playCount(page)).toBe(2);
	expect((await plays(page))[1]).toEqual({ src: ITEMS[0]!.streamUrl, time: 0 });
	await expect(nowPlaying(page)).toContainText('Coral Night');
	expect(await queueOrder(page)).toEqual(['lib-coral', 'lib-pine', 'lib-ember']);
});

test('Queue follows the edited order, then wraps to the first track', async ({ page }) => {
	await openLibrary(page);
	await enqueue(page);
	await setRepeat(page, 'queue');
	await queueClick(page.getByRole('button', { name: 'Move Ember Line up', exact: true }));
	expect(await queueOrder(page)).toEqual(['lib-coral', 'lib-ember', 'lib-pine']);
	await playCurrent(page);
	for (const [title, order] of [
		['Ember Line', ['lib-ember', 'lib-pine']],
		['Pine Morning', ['lib-pine']],
		['Coral Night', ['lib-coral', 'lib-ember', 'lib-pine']]
	] as const) {
		await fireEnded(page);
		await expect(nowPlaying(page)).toContainText(title);
		await expectAnnouncement(page, title);
		expect(await queueOrder(page)).toEqual(order);
	}
	await expect.poll(() => playCount(page)).toBe(4);
});

test('an empty queue renders no audio and never autoplays', async ({ page }) => {
	await openLibrary(page);
	await expect(page.getByRole('region', { name: 'Player', exact: true })).toHaveCount(0);
	await expect(audio(page)).toHaveCount(0);
	await settle(page);
	expect(await playCount(page)).toBe(0);
});

test('manual pause and a stale ended stay inert under every mode', async ({ page }) => {
	await openLibrary(page);
	await enqueue(page);
	await playCurrent(page);
	for (const mode of MODES) {
		await setRepeat(page, mode);
		await audio(page).evaluate((element) => (element as HTMLMediaElement).pause());
		await fireEnded(page, 'stale');
		await settle(page);
		expect(await playCount(page), mode).toBe(1);
		await expect(nowPlaying(page)).toContainText('Coral Night');
		await expectSilent(page);
	}
});

test('auth teardown clears the queue and a detached ended never plays into the next session', async ({ page }) => {
	const library = { current: ITEMS as unknown[] };
	await openLibrary(page, library);
	await enqueue(page, ['lib-coral', 'lib-pine']);
	await setRepeat(page, 'queue');
	await playCurrent(page);
	const detached = await audio(page).elementHandle();
	const otherTab = await page.context().newPage();
	await otherTab.goto('/login');
	await otherTab.evaluate(() => {
		localStorage.setItem('nntune.library.auth-transition.v1', 'test-auth-transition');
		localStorage.removeItem('nntune.library.auth-transition.v1');
	});
	await otherTab.close();
	await expect(page.getByRole('alert')).toContainText(/session changed/i);
	await expect(page.getByTestId('queue-item')).toHaveCount(0);
	expect(await detached!.evaluate((element) => element.isConnected)).toBe(false);
	await detached!.evaluate((element) => {
		Object.defineProperty(element, 'ended', { value: true, configurable: true });
		element.dispatchEvent(new Event('ended'));
	});
	await settle(page);
	expect(await playCount(page)).toBe(1);
	await expectSilent(page);
	library.current = [{ id: 'lib-bravo', title: 'Bravo Song', streamUrl: '/test-audio/lib-bravo' }];
	await page.getByRole('button', { name: 'Retry', exact: true }).click();
	await expect(page.getByTestId('library-list')).toContainText('Bravo Song');
	await expect(page.getByTestId('queue-item')).toHaveCount(0);
	expect(await playCount(page)).toBe(1);
});

for (const mode of ['one', 'queue'] as const) {
	test(`a detached ended after clearing the queue starts nothing under ${mode}`, async ({ page }) => {
		await openLibrary(page);
		await enqueue(page, ['lib-coral', 'lib-pine']);
		await setRepeat(page, mode);
		await playCurrent(page);
		const detached = await audio(page).elementHandle();
		await page.getByRole('button', { name: 'Clear queue', exact: true }).click();
		await page.getByRole('button', { name: 'Yes, clear queue', exact: true }).click();
		await expect(page.getByTestId('queue-item')).toHaveCount(0);
		await detached!.evaluate((element) => element.dispatchEvent(new Event('ended')));
		await settle(page);
		expect(await playCount(page)).toBe(1);
		await expect(nowPlaying(page)).toContainText('Queue is empty');
	});
}

for (const mode of MODES) {
	test(`explicit Next stays clamped at the tail under ${mode}`, async ({ page }) => {
		await openLibrary(page);
		await enqueue(page, ['lib-coral', 'lib-pine']);
		await setRepeat(page, mode);
		await nextButton(page).click();
		await expect(nowPlaying(page)).toContainText('Pine Morning');
		const before = await playCount(page);
		await expect(nextButton(page)).toBeDisabled();
		await settle(page);
		expect(await playCount(page)).toBe(before);
		await expect(nowPlaying(page)).toContainText('Pine Morning');
		expect(await queueOrder(page)).toEqual(['lib-pine']);
	});
}
