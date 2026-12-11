import { expect, test, type Page } from '@playwright/test';

const STORAGE_KEY = 'nntune:demo-recently-played:v1';

async function openPlayer(page: Page, url = '/demo/player'): Promise<void> {
	// Hold media pending: fulfilling garbage bytes would fire a native error event on the real element.
	await page.route('**/api/demo/audio**', () => {});
	await page.addInitScript(() => {
		HTMLMediaElement.prototype.play = function () {
			return Promise.resolve();
		};
		HTMLMediaElement.prototype.pause = function () {};
	});
	await page.goto(url);
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
}

/** Browser end-of-media: both flags set, then pause before ended. */
async function naturalEnd(page: Page): Promise<void> {
	await page.getByTestId('demo-audio').evaluate((el) => {
		Object.defineProperty(el, 'paused', { value: true, configurable: true });
		Object.defineProperty(el, 'ended', { value: true, configurable: true });
		el.dispatchEvent(new Event('pause'));
		el.dispatchEvent(new Event('ended'));
	});
}

async function storedEntries(page: Page): Promise<{ trackId: string; playedAt: number }[]> {
	const raw = await page.evaluate((key) => sessionStorage.getItem(key), STORAGE_KEY);
	if (raw === null) return [];
	return JSON.parse(raw) as { trackId: string; playedAt: number }[];
}

async function recentIds(page: Page): Promise<string[]> {
	return page.getByTestId('recent-item').evaluateAll((items) =>
		items.map((item) => item.getAttribute('data-track-id') ?? '')
	);
}

test('RP-B-02 a completed play appends the completed track with title and played-at', async ({
	page
}) => {
	await openPlayer(page);
	await page.getByTestId('queue-select-demo-track').click();
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');

	await naturalEnd(page);

	await expect(page.getByTestId('recent-item')).toHaveCount(1);
	const item = page.getByTestId('recent-item').first();
	await expect(item).toHaveAttribute('data-track-id', 'demo-track');
	await expect(item).toContainText('Demo track');
	const playedAt = page.getByTestId('recent-played-at-demo-track');
	await expect(playedAt).toBeVisible();
	expect(((await playedAt.textContent()) ?? '').trim().length).toBeGreaterThan(0);
	await expect(page.getByTestId('recently-played-empty')).toBeHidden();
});

test('RP-B-03 explicit Next records the newly selected track', async ({ page }) => {
	await openPlayer(page);

	await page.getByTestId('player-next').click();

	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	expect(await recentIds(page)).toEqual(['second-signal']);
});

test('RP-B-05 a play-press records the current track', async ({ page }) => {
	await openPlayer(page);

	await page.keyboard.press('k');

	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	expect(await recentIds(page)).toEqual(['demo-track']);
});

test('RP-B-06 re-plays dedupe to the front; auto-advance appends nothing extra', async ({
	page
}) => {
	await openPlayer(page);
	await page.getByTestId('queue-select-demo-track').click();
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');

	await naturalEnd(page);
	expect(await recentIds(page)).toEqual(['demo-track']);
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');

	await page.getByTestId('player-next').click();
	expect(await recentIds(page)).toEqual(['third-light', 'demo-track']);

	await page.getByTestId('player-prev').click();
	expect(await recentIds(page)).toEqual(['second-signal', 'third-light', 'demo-track']);

	await page.getByTestId('queue-select-demo-track').click();
	expect(await recentIds(page)).toEqual(['demo-track', 'second-signal', 'third-light']);
});

test('RP-B-07 seeks never append', async ({ page }) => {
	await openPlayer(page);
	await page.getByTestId('queue-select-demo-track').click();
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');

	await page.keyboard.press('l');
	await page.getByTestId('demo-audio').evaluate((el) => {
		el.dispatchEvent(new Event('seeking'));
		el.dispatchEvent(new Event('seeked'));
	});
	await page.keyboard.press('j');

	expect(await recentIds(page)).toEqual(['demo-track']);
	expect(await storedEntries(page)).toHaveLength(1);
});

test('RP-B-10 clearing the queue keeps history and the copy says so', async ({ page }) => {
	await openPlayer(page);
	await page.getByTestId('queue-select-demo-track').click();
	await naturalEnd(page);
	expect(await recentIds(page)).toEqual(['demo-track']);

	await page.getByTestId('queue-clear').click();

	await expect(page.getByTestId('player-status')).toHaveText('Status: empty');
	expect(await recentIds(page)).toEqual(['demo-track']);
	await expect(page.getByTestId('recently-played')).toContainText(/queue/i);
});

test('RP-B-11 replay selects the track and moves it to the front without duplicating', async ({
	page
}) => {
	await openPlayer(page);
	await page.getByTestId('queue-select-demo-track').click();
	await naturalEnd(page);
	await page.getByTestId('player-next').click();
	expect(await recentIds(page)).toEqual(['third-light', 'demo-track']);

	await page.getByTestId('recent-replay-demo-track').click();

	await expect(page.getByTestId('now-playing')).toContainText('Demo track');
	expect(await recentIds(page)).toEqual(['demo-track', 'third-light']);
});

test('RP-B-12 replay is keyboard operable', async ({ page }) => {
	await openPlayer(page);
	await page.getByTestId('queue-select-demo-track').click();
	await naturalEnd(page);
	await page.getByTestId('player-next').click();
	expect(await recentIds(page)).toEqual(['third-light', 'demo-track']);

	await page.getByTestId('recent-replay-demo-track').focus();
	await page.keyboard.press('Enter');

	await expect(page.getByTestId('now-playing')).toContainText('Demo track');
	expect(await recentIds(page)).toEqual(['demo-track', 'third-light']);
});

test('RP-B-13 Clear empties the list and persists []', async ({ page }) => {
	await openPlayer(page);
	await page.getByTestId('queue-select-demo-track').click();
	await naturalEnd(page);
	await expect(page.getByTestId('recent-item')).toHaveCount(1);

	await page.getByTestId('recently-played-clear').click();

	await expect(page.getByTestId('recent-item')).toHaveCount(0);
	await expect(page.getByTestId('recently-played-empty')).toBeVisible();
	expect(await page.evaluate((key) => sessionStorage.getItem(key), STORAGE_KEY)).toBe('[]');
});

test('RP-B-14 corrupt storage falls back to the empty state with the page usable', async ({
	page
}) => {
	await page.route('**/api/demo/audio**', () => {});
	await page.addInitScript((key) => {
		sessionStorage.setItem(key, '{oops');
	}, STORAGE_KEY);
	await page.addInitScript(() => {
		HTMLMediaElement.prototype.play = function () {
			return Promise.resolve();
		};
		HTMLMediaElement.prototype.pause = function () {};
	});
	await page.goto('/demo/player');

	await expect(page.getByTestId('queue-item')).toHaveCount(3);
	await expect(page.getByTestId('recently-played-empty')).toBeVisible();
	await expect(page.getByTestId('recent-item')).toHaveCount(0);

	await page.getByTestId('queue-select-demo-track').click();
	expect(await recentIds(page)).toEqual(['demo-track']);
});

test('RP-B-15 reload persists entries within the session', async ({ page }) => {
	await openPlayer(page);
	await page.getByTestId('queue-select-demo-track').click();
	await naturalEnd(page);
	await page.getByTestId('player-next').click();
	expect(await recentIds(page)).toEqual(['third-light', 'demo-track']);

	await page.reload();
	await expect(page.getByTestId('queue-item')).toHaveCount(3);

	expect(await recentIds(page)).toEqual(['third-light', 'demo-track']);
});

test('RP-B-19 pause appends nothing; play-after-pause does not duplicate', async ({ page }) => {
	await openPlayer(page);
	await page.keyboard.press('k');
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	expect(await recentIds(page)).toEqual(['demo-track']);

	await page.keyboard.press('k');
	await expect(page.getByTestId('player-status')).toHaveText('Status: paused');
	expect(await recentIds(page)).toEqual(['demo-track']);

	await page.keyboard.press('k');
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	expect(await recentIds(page)).toEqual(['demo-track']);
	expect(await storedEntries(page)).toHaveLength(1);
});

test('RP-B-20 speed and sleep comforts never append and keep working', async ({ page }) => {
	await openPlayer(page);
	await page.getByTestId('queue-select-demo-track').click();
	expect(await recentIds(page)).toEqual(['demo-track']);

	await page.getByTestId('playback-speed').selectOption('1.5');
	await page.getByTestId('sleep-timer-set-end-of-track').click();
	await expect(page.getByTestId('sleep-timer-status')).toHaveText('Sleep at end of track');
	await page.getByTestId('sleep-timer-cancel').click();
	await expect(page.getByTestId('sleep-timer-status')).toHaveText('Sleep timer off');

	expect(await recentIds(page)).toEqual(['demo-track']);
	expect(await storedEntries(page)).toHaveLength(1);
	await expect(page.getByTestId('playback-speed')).toHaveValue('1.5');
});

type ReviewMedia = {
	mode: 'resolve' | 'reject';
	handlers: Map<MediaSessionAction, MediaSessionActionHandler | null>;
};

async function openReviewPlayer(page: Page): Promise<void> {
	await page.clock.setFixedTime(new Date('2026-01-01T12:00:00Z'));
	await page.addInitScript(() => {
		const control: ReviewMedia = { mode: 'resolve', handlers: new Map() };
		Object.assign(window, { __recentReviewMedia: control });
		HTMLMediaElement.prototype.play = function () {
			return control.mode === 'reject'
				? Promise.reject(new Error('fixture autoplay failed'))
				: Promise.resolve();
		};
		HTMLMediaElement.prototype.pause = function () {};
		navigator.mediaSession.setActionHandler = (action, handler) => {
			control.handlers.set(action, handler);
		};
	});
	await page.route('**/api/demo/audio**', () => {});
	await page.goto('/demo/player');
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
}

async function reviewMediaAction(page: Page, action: 'play' | 'pause'): Promise<void> {
	await page.evaluate((name) => {
		const control = (window as unknown as { __recentReviewMedia: ReviewMedia }).__recentReviewMedia;
		const handler = control.handlers.get(name);
		if (!handler) throw new Error(`missing MediaSession ${name} handler`);
		handler({ action: name });
	}, action);
}

async function nativePlay(page: Page): Promise<void> {
	await page.getByTestId('demo-audio').evaluate((el) => {
		Object.defineProperty(el, 'paused', { value: false, configurable: true });
		Object.defineProperty(el, 'ended', { value: false, configurable: true });
		el.dispatchEvent(new Event('play'));
		el.dispatchEvent(new Event('playing'));
	});
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
}

async function failAutoAdvance(page: Page): Promise<void> {
	await page.getByTestId('queue-select-demo-track').click();
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await page.evaluate(() => {
		(window as unknown as { __recentReviewMedia: ReviewMedia }).__recentReviewMedia.mode = 'reject';
	});
	await naturalEnd(page);
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await expect(page.getByTestId('player-status')).toHaveText('Status: error');
	await expect(page.getByTestId('player-error')).toBeVisible();
	expect(await recentIds(page)).toEqual(['demo-track']);
	expect((await storedEntries(page)).map((entry) => entry.trackId)).toEqual(['demo-track']);
}

test.describe('review regressions', () => {
	const backendCalls = new WeakMap<Page, string[]>();
	test.beforeEach(async ({ page }) => {
		const calls: string[] = [];
		backendCalls.set(page, calls);
		await page.route('**/*', async (route) => {
			const request = route.request();
			if (['fetch', 'xhr'].includes(request.resourceType()) || request.method() !== 'GET') {
				calls.push(`${request.method()} ${request.url()}`);
				await route.abort();
			} else {
				await route.fallback();
			}
		});
	});
	test.afterEach(async ({ page }) => {
		expect(backendCalls.get(page), 'synthetic player flows must make zero backend calls').toEqual([]);
	});

	for (const retry of [
		{ id: 'RP-B-22', name: 'keyboard k', action: (page: Page) => page.keyboard.press('k') },
		{ id: 'RP-B-23', name: 'MediaSession play', action: (page: Page) => reviewMediaAction(page, 'play') }
	]) {
		test(`${retry.id} ${retry.name} retry of failed auto-advance preserves entries and timestamps`, async ({
			page
		}) => {
			await openReviewPlayer(page);
			await failAutoAdvance(page);
			const before = await storedEntries(page);
			expect(before[0]?.playedAt).toBe(new Date('2026-01-01T12:00:00Z').getTime());

			await page.clock.setFixedTime(new Date('2026-01-01T12:01:00Z'));
			await page.evaluate(() => {
				(window as unknown as { __recentReviewMedia: ReviewMedia }).__recentReviewMedia.mode = 'resolve';
			});
			await retry.action(page);
			await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
			await nativePlay(page);
			await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
			await expect(page.getByTestId('player-error')).toHaveCount(0);
			expect.soft(await recentIds(page)).toEqual(['demo-track']);
			expect(await storedEntries(page)).toEqual(before);
		});
	}

	test('RP-B-24 non-error MediaSession play records the paused auto-advanced track', async ({ page }) => {
		await openReviewPlayer(page);
		await page.getByTestId('queue-select-demo-track').click();
		await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
		await naturalEnd(page);
		await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
		await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
		expect(await recentIds(page)).toEqual(['demo-track']);
		const before = await storedEntries(page);
		await reviewMediaAction(page, 'pause');
		await expect(page.getByTestId('player-status')).toHaveText('Status: paused');
		await page.clock.setFixedTime(new Date('2026-01-01T12:01:00Z'));

		await reviewMediaAction(page, 'play');

		await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
		expect(await recentIds(page)).toEqual(['second-signal', 'demo-track']);
		expect(await storedEntries(page)).toEqual([
			{ trackId: 'second-signal', playedAt: new Date('2026-01-01T12:01:00Z').getTime() },
			...before
		]);
	});

	test('RP-B-25 native play from selected moves the current track ahead of a newer entry', async ({ page }) => {
		const seeded = [
			{ trackId: 'second-signal', playedAt: 2000 },
			{ trackId: 'demo-track', playedAt: 1000 }
		];
		await page.addInitScript(({ key, entries }) => {
			sessionStorage.setItem(key, JSON.stringify(entries));
		}, { key: STORAGE_KEY, entries: seeded });
		await openReviewPlayer(page);
		await expect(page.getByTestId('now-playing')).toContainText('Demo track');
		await expect(page.getByTestId('player-status')).toHaveText('Status: selected');
		expect(await recentIds(page)).toEqual(['second-signal', 'demo-track']);

		await nativePlay(page);

		expect(await recentIds(page)).toEqual(['demo-track', 'second-signal']);
		expect(await storedEntries(page)).toEqual([
			{ trackId: 'demo-track', playedAt: new Date('2026-01-01T12:00:00Z').getTime() },
			seeded[0]
		]);
	});

	for (const navigation of [
		{ key: 'n', from: 'demo-track', fromTitle: 'Demo track' },
		{ key: 'p', from: 'third-light', fromTitle: 'Third Light' }
	]) {
		test(`RP-B-26 keyboard ${navigation.key} records the new track and preserves resume across reload`, async ({ page }) => {
			await openReviewPlayer(page);
			await page.getByTestId(`queue-select-${navigation.from}`).click();
			await expect(page.getByTestId('now-playing')).toContainText(navigation.fromTitle);
			await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
			expect(await recentIds(page)).toEqual([navigation.from]);
			await page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => {
				el.currentTime = 31.25;
				el.dispatchEvent(new Event('timeupdate'));
			});
			await page.clock.setFixedTime(new Date('2026-01-01T12:01:00Z'));

			await page.keyboard.press(navigation.key);

			await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
			await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
			expect(await recentIds(page)).toEqual(['second-signal', navigation.from]);
			const entries = await storedEntries(page);
			expect(entries).toEqual([
				{ trackId: 'second-signal', playedAt: new Date('2026-01-01T12:01:00Z').getTime() },
				{ trackId: navigation.from, playedAt: new Date('2026-01-01T12:00:00Z').getTime() }
			]);
			expect(await page.evaluate((from) => {
				const saved = JSON.parse(localStorage.getItem('nntune:resume:v1') ?? '{}');
				return saved[from];
			}, navigation.from)).toBe(31.25);

			await page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => {
				el.currentTime = 42.5;
				el.dispatchEvent(new Event('timeupdate'));
			});
			await page.reload();
			await expect(page.getByTestId('queue-item')).toHaveCount(3);
			await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
			await expect.poll(() => page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => el.currentTime)).toBe(42.5);
			expect(await recentIds(page)).toEqual(['second-signal', navigation.from]);
			expect(await storedEntries(page)).toEqual(entries);
		});
	}
});
