import { expect, test, type ElementHandle, type Page, type TestInfo } from '@playwright/test';
import { nextButton, openQueue, queueSong } from './helpers/library-page.js';

test.setTimeout(30_000);
test.use({ viewport: { width: 1000, height: 740 } });

type Item = { id: string; title: string; artist?: string; streamUrl?: string };
type Calls = { play: number; pause: number; load: number };

const ITEMS: Item[] = [
	{ id: 'lr-coral', title: 'Coral Night', artist: 'Mira', streamUrl: '/test-audio/lr-coral' },
	{ id: 'lr-pine', title: 'Pine Morning', artist: 'North', streamUrl: '/test-audio/lr-pine' },
	{ id: 'lr-ember', title: 'Ember Line', streamUrl: '/test-audio/lr-ember' }
];
const NEXT_ACCOUNT: Item[] = [
	{ id: 'lr-bravo', title: 'Bravo Song', artist: 'Next Account', streamUrl: '/test-audio/lr-bravo' }
];

const SUCCESS = /restarted|back to (the )?start|from the start/i;
const ALREADY = /already at (the )?start/i;
const FAILURE = /could not|unable|failed|unavailable/i;
const EXPLANATION = /unavailable|not available|cannot|can't|unable|waiting|loading|metadata|seekable|not ready/i;

const playerRegion = (page: Page) => page.getByRole('region', { name: 'Player', exact: true });
const audio = (page: Page) => page.getByTestId('audio-player');
const restartButton = (page: Page) => page.getByTestId('library-restart');
const restartStatus = (page: Page) => page.getByTestId('library-restart-status');
const row = (page: Page, id: string) => page.locator(`[data-testid="library-item"][data-id="${id}"]`);

async function openLibrary(
	page: Page,
	options: { url?: string; items?: Item[]; payload?: { current: Item[] } } = {}
) {
	const payload = options.payload ?? { current: options.items ?? ITEMS };
	await page.route('**/api/library', (route) =>
		route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(payload.current) })
	);
	await page.route('**/test-audio/**', () => {});
	await page.addInitScript(() => {
		const calls: Calls = { play: 0, pause: 0, load: 0 };
		(window as unknown as { __lrCalls: Calls }).__lrCalls = calls;
		HTMLMediaElement.prototype.play = function () {
			calls.play += 1;
			return new Promise<void>(() => {});
		};
		HTMLMediaElement.prototype.pause = function () {
			calls.pause += 1;
		};
		const rawLoad = HTMLMediaElement.prototype.load;
		HTMLMediaElement.prototype.load = function () {
			calls.load += 1;
			return rawLoad.call(this);
		};
	});
	await page.goto(options.url ?? '/library/tracks');
	await expect(page.getByTestId('library-item')).toHaveCount(payload.current.length);
	if (options.url?.includes('track=')) await openQueue(page);
	return payload;
}

async function selectRow(page: Page, id: string) {
	await queueSong(row(page, id));
}

async function settle(page: Page) {
	await page.evaluate(
		() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())))
	);
}

async function callsOf(page: Page): Promise<Calls> {
	return page.evaluate(() => ({ ...(window as unknown as { __lrCalls: Calls }).__lrCalls }));
}

async function queueOrder(page: Page) {
	return page
		.getByTestId('queue-item')
		.evaluateAll((els) => els.map((el) => el.getAttribute('data-track-id')));
}

async function currentQueueId(page: Page): Promise<string | null> {
	const ids = await page
		.locator('[data-testid="queue-item"][aria-current="true"]')
		.evaluateAll((els) => els.map((el) => el.getAttribute('data-track-id')));
	return ids[0] ?? null;
}

type MockSeed = {
	time: number;
	duration: number;
	ranges?: [number, number][];
	paused?: boolean;
	readyState?: number;
};

async function mockMedia(page: Page, seed: MockSeed) {
	await audio(page).evaluate((el: HTMLAudioElement, s: Required<MockSeed>) => {
		let time = s.time;
		Object.defineProperty(el, 'duration', { value: s.duration, configurable: true });
		Object.defineProperty(el, 'currentTime', {
			get: () => time,
			set: (next: number) => {
				time = next;
			},
			configurable: true
		});
		Object.defineProperty(el, 'seekable', {
			get: () => ({
				length: s.ranges.length,
				start: (i: number) => s.ranges[i][0],
				end: (i: number) => s.ranges[i][1]
			}),
			configurable: true
		});
		Object.defineProperty(el, 'paused', { value: s.paused, configurable: true });
		Object.defineProperty(el, 'readyState', { value: s.readyState, configurable: true });
	}, {
		time: seed.time,
		duration: seed.duration,
		ranges: seed.ranges ?? [[0, seed.duration]],
		paused: seed.paused ?? true,
		readyState: seed.readyState ?? 4
	});
}

async function signalMedia(page: Page) {
	await audio(page).evaluate((el: HTMLAudioElement) => {
		for (const name of ['loadedmetadata', 'durationchange', 'canplay', 'progress', 'timeupdate']) {
			el.dispatchEvent(new Event(name));
		}
	});
	await settle(page);
}

async function timeOf(page: Page): Promise<number> {
	return audio(page).evaluate((el: HTMLAudioElement) => el.currentTime);
}

const timeRepr = (value: number) => (Number.isNaN(value) ? 'NaN' : value);

async function hookState(page: Page): Promise<'missing' | 'disabled' | 'enabled'> {
	const button = restartButton(page);
	if ((await button.count()) === 0) return 'missing';
	return (await button.isDisabled()) ? 'disabled' : 'enabled';
}

async function requireHook(page: Page, caseId: string) {
	const state = await hookState(page);
	expect(
		state,
		JSON.stringify({
			case_id: caseId,
			expected: 'a visible Restart current track button (data-testid="library-restart") in the Player region',
			actual: state,
			status: 'RED',
			error_code: 'LIBRARY_RESTART_MISSING',
			next_action: 'render the native library-restart button beside the library native player; do not edit this file'
		})
	).not.toBe('missing');
	return state;
}

async function statusText(page: Page): Promise<string> {
	if ((await restartStatus(page).count()) !== 1) return '';
	return ((await restartStatus(page).textContent()) ?? '').replace(/\s+/g, ' ').trim();
}

async function outcome(page: Page, trackTitle: string) {
	const text = await statusText(page);
	return {
		count: await restartStatus(page).count(),
		inPlayer: (await playerRegion(page).getByTestId('library-restart-status').count()) === 1,
		success: SUCCESS.test(text) && !ALREADY.test(text),
		already: ALREADY.test(text),
		failure: FAILURE.test(text) && !SUCCESS.test(text),
		namesTrack: text.includes(trackTitle),
		concise: text.length > 0 && text.length < 100,
		polite:
			(await restartStatus(page).count()) === 1 &&
			(await restartStatus(page).evaluate(
				(el) => el.getAttribute('aria-live') === 'polite' || el.getAttribute('role') === 'status'
			))
	};
}

const okOutcome = {
	count: 1,
	inPlayer: true,
	success: true,
	already: false,
	failure: false,
	namesTrack: true,
	concise: true,
	polite: true
};

async function explanationVisible(page: Page): Promise<boolean> {
	if ((await playerRegion(page).count()) !== 1) return false;
	const text = await playerRegion(page).innerText().catch(() => '');
	return EXPLANATION.test(text);
}

async function check(testInfo: TestInfo, expected: unknown, actual: unknown) {
	let passed = false;
	try {
		expect(actual).toEqual(expected);
		passed = true;
	} finally {
		const receipt = {
			case_id: testInfo.title.split(' ')[0],
			expected,
			actual,
			status: passed ? 'GREEN' : 'RED',
			error_code: passed ? null : 'LIBRARY_RESTART_CONTRACT',
			next_action: passed
				? 'preserve acceptance'
				: 'implement the library restart contract in the library page; do not edit this file'
		};
		const body = JSON.stringify(receipt);
		console.log(body);
		await testInfo.attach('acceptance-case.json', { body, contentType: 'application/json' });
	}
}

test.afterEach(async ({}, testInfo) => {
	if (testInfo.attachments.some((attachment) => attachment.name === 'acceptance-case.json')) return;
	const errors = testInfo.errors.map((error) => error.message ?? String(error));
	const missingHook = errors.some((message) => message.includes('LIBRARY_RESTART_MISSING'));
	const body = JSON.stringify({
		case_id: testInfo.title.split(' ')[0],
		expected: 'reach behavioral assertion',
		actual: errors,
		status: missingHook ? 'RED' : 'ERROR',
		error_code: missingHook ? 'LIBRARY_RESTART_MISSING' : 'HARNESS_OR_ACTION_FAILURE',
		next_action: missingHook
			? 'render the native library-restart button beside the library native player; do not edit this file'
			: 'repair harness/action; not verified feature RED'
	});
	console.log(body);
	await testInfo.attach('acceptance-case.json', { body, contentType: 'application/json' });
});

async function mountCoral(page: Page) {
	await selectRow(page, 'lr-coral');
	await expect(audio(page)).toHaveCount(1);
	await expect(page.getByTestId('library-now-playing')).toContainText('Coral Night');
}

test('LIBRESTART-LR03 pointer restart while paused preserves intent src queue rate volume and node', async ({ page }, info) => {
	await openLibrary(page);
	await mountCoral(page);
	await selectRow(page, 'lr-pine');
	await mockMedia(page, { time: 30, duration: 120, paused: true });
	await audio(page).evaluate((el: HTMLAudioElement & { __lrMarker?: string }) => {
		el.__lrMarker = 'same-node';
		el.playbackRate = 1.5;
		el.volume = 0.4;
	});
	await signalMedia(page);
	await requireHook(page, 'LIBRESTART-LR03');
	const before = { calls: await callsOf(page), queue: await queueOrder(page) };

	await restartButton(page).click();
	await expect.poll(() => timeOf(page)).toBe(0);

	await check(info, {
		time: 0,
		paused: true,
		src: '/test-audio/lr-coral',
		sameNode: true,
		queue: before.queue,
		current: 'lr-coral',
		rate: 1.5,
		volume: 0.4,
		extraCalls: { play: 0, pause: 0, load: 0 },
		audioControls: true,
		outcome: okOutcome
	}, {
		time: await timeOf(page),
		paused: await audio(page).evaluate((el: HTMLAudioElement) => el.paused),
		src: await audio(page).getAttribute('src'),
		sameNode: await audio(page).evaluate(
			(el: HTMLAudioElement & { __lrMarker?: string }) => el.__lrMarker === 'same-node'
		),
		queue: await queueOrder(page),
		current: await currentQueueId(page),
		rate: await audio(page).evaluate((el: HTMLAudioElement) => el.playbackRate),
		volume: await audio(page).evaluate((el: HTMLAudioElement) => el.volume),
		extraCalls: await callsOf(page).then((after) => ({
			play: after.play - before.calls.play,
			pause: after.pause - before.calls.pause,
			load: after.load - before.calls.load
		})),
		audioControls: await audio(page).evaluate((el: HTMLAudioElement) => el.hasAttribute('controls')),
		outcome: await outcome(page, 'Coral Night')
	});
	await expect(page.getByTestId('library-now-playing')).toContainText('Coral Night');
});

test('LIBRESTART-LR04 pointer restart while playing preserves playing intent without transport calls', async ({ page }, info) => {
	await openLibrary(page);
	await mountCoral(page);
	await mockMedia(page, { time: 45, duration: 120, paused: false });
	await audio(page).evaluate((el: HTMLAudioElement) => {
		el.dispatchEvent(new Event('play'));
		el.dispatchEvent(new Event('playing'));
	});
	await signalMedia(page);
	await requireHook(page, 'LIBRESTART-LR04');
	const before = await callsOf(page);

	await restartButton(page).click();
	await expect.poll(() => timeOf(page)).toBe(0);

	await check(info, {
		time: 0,
		paused: false,
		extraCalls: { play: 0, pause: 0, load: 0 },
		outcome: okOutcome
	}, {
		time: await timeOf(page),
		paused: await audio(page).evaluate((el: HTMLAudioElement) => el.paused),
		extraCalls: await callsOf(page).then((after) => ({
			play: after.play - before.play,
			pause: after.pause - before.pause,
			load: after.load - before.load
		})),
		outcome: await outcome(page, 'Coral Night')
	});
});

test('LIBRESTART-LR06 restart at zero is a truthful already-at-start no-op', async ({ page }, info) => {
	await openLibrary(page);
	await mountCoral(page);
	await mockMedia(page, { time: 0, duration: 120 });
	await signalMedia(page);
	const state = await requireHook(page, 'LIBRESTART-LR06');
	const before = await callsOf(page);

	if (state === 'enabled') await restartButton(page).click();
	await settle(page);

	const result = await outcome(page, 'Coral Night');
	await check(info, {
		state: 'enabled',
		time: 0,
		already: true,
		success: false,
		concise: true,
		extraCalls: { play: 0, pause: 0, load: 0 }
	}, {
		state,
		time: await timeOf(page),
		already: result.already,
		success: result.success,
		concise: result.concise,
		extraCalls: await callsOf(page).then((after) => ({
			play: after.play - before.play,
			pause: after.pause - before.pause,
			load: after.load - before.load
		}))
	});
});

test('LIBRESTART-LR07 nonfinite or unseekable media disables with an explanation, then enables live', async ({ page }, info) => {
	await openLibrary(page);
	await mountCoral(page);
	await mockMedia(page, { time: 30, duration: 120 });
	await requireHook(page, 'LIBRESTART-LR07');

	const invalid: { seed: MockSeed; at: number }[] = [
		{ seed: { time: 30, duration: Number.NaN, ranges: [], readyState: 0 }, at: 30 },
		{ seed: { time: 30, duration: Number.POSITIVE_INFINITY, ranges: [[0, 120]] }, at: 30 },
		{ seed: { time: 0, duration: 0, ranges: [] }, at: 0 },
		{ seed: { time: 30, duration: 120, ranges: [] }, at: 30 },
		{ seed: { time: 30, duration: 120, ranges: [[10, 120]] }, at: 30 },
		{ seed: { time: Number.NaN, duration: 120, ranges: [[0, 120]] }, at: Number.NaN }
	];
	const seen = [];
	for (const { seed, at } of invalid) {
		await mockMedia(page, seed);
		await signalMedia(page);
		seen.push({
			state: await hookState(page),
			explanation: await explanationVisible(page),
			time: timeRepr(await timeOf(page)),
			at: timeRepr(at)
		});
	}

	await mockMedia(page, { time: 30, duration: 120 });
	await signalMedia(page);
	const liveState = await hookState(page);
	if (liveState === 'enabled') await restartButton(page).click();
	await settle(page);

	await check(info, {
		invalid: invalid.map(({ at }) => ({ state: 'disabled', explanation: true, time: timeRepr(at), at: timeRepr(at) })),
		liveState: 'enabled',
		afterRestart: 0,
		outcome: okOutcome
	}, {
		invalid: seen,
		liveState,
		afterRestart: await timeOf(page),
		outcome: await outcome(page, 'Coral Night')
	});
});

test('LIBRESTART-LR09 a silently ignoring seek setter never reports success from the attempted write', async ({ page }, info) => {
	const errors: string[] = [];
	page.on('pageerror', (error) => errors.push(String(error)));
	await openLibrary(page);
	await mountCoral(page);
	await audio(page).evaluate((el: HTMLAudioElement) => {
		Object.defineProperty(el, 'duration', { value: 120, configurable: true });
		Object.defineProperty(el, 'currentTime', {
			get: () => 30,
			set: () => {},
			configurable: true
		});
		Object.defineProperty(el, 'seekable', {
			get: () => ({ length: 1, start: () => 0, end: () => 120 }),
			configurable: true
		});
		Object.defineProperty(el, 'readyState', { value: 4, configurable: true });
	});
	await signalMedia(page);
	const state = await requireHook(page, 'LIBRESTART-LR09');

	if (state === 'enabled') await restartButton(page).click();
	await settle(page);

	const result = await outcome(page, 'Coral Night');
	await check(info, {
		state: 'enabled',
		time: 30,
		failure: true,
		success: false,
		pageErrors: 0
	}, {
		state,
		time: await timeOf(page),
		failure: result.failure,
		success: result.success,
		pageErrors: errors.length
	});
});

test('LIBRESTART-LR10 restart follows the current element and source after Next; stale events are ignored', async ({ page }, info) => {
	await openLibrary(page);
	await mountCoral(page);
	await selectRow(page, 'lr-pine');
	await mockMedia(page, { time: 30, duration: 120 });
	await signalMedia(page);
	await requireHook(page, 'LIBRESTART-LR10');
	const stale = (await audio(page).elementHandle()) as ElementHandle<HTMLAudioElement> | null;
	expect(stale, 'LIBRESTART-LR10: expected a library audio element before Next').not.toBeNull();
	if (!stale) return;
	await stale.evaluate((el: HTMLAudioElement & { __lrMarker?: string }) => {
		el.__lrMarker = 'pre-next';
	});

	await nextButton(page).click();
	await expect(page.getByTestId('library-now-playing')).toContainText('Pine Morning');
	const replaced = !(await audio(page).evaluate(
		(el: HTMLAudioElement & { __lrMarker?: string }) => el.__lrMarker === 'pre-next'
	));

	await mockMedia(page, { time: 50, duration: 200 });
	await signalMedia(page);
	if (replaced) {
		await stale.evaluate((el: HTMLAudioElement) => {
			el.dispatchEvent(new Event('loadedmetadata'));
			el.dispatchEvent(new Event('durationchange'));
		});
		await settle(page);
	}
	const stateAfterStale = await hookState(page);
	if (stateAfterStale === 'enabled') await restartButton(page).click();
	await settle(page);

	await check(info, {
		current: 'lr-pine',
		src: '/test-audio/lr-pine',
		stateAfterStale: 'enabled',
		time: 0,
		staleTimeUntouched: true,
		outcome: okOutcome
	}, {
		current: await currentQueueId(page),
		src: await audio(page).getAttribute('src'),
		stateAfterStale,
		time: await timeOf(page),
		staleTimeUntouched: replaced
			? (await stale.evaluate((el: HTMLAudioElement) => el.currentTime)) === 30
			: true,
		outcome: await outcome(page, 'Pine Morning')
	});
});

test('LIBRESTART-LR11 an explicit restart supersedes a pending inbound-share seek for that source', async ({ page }, info) => {
	await openLibrary(page, { url: '/library/tracks?track=lr-coral&t=77' });
	await expect(page.getByTestId('library-now-playing')).toContainText('Coral Night');
	await expect(audio(page)).toHaveCount(1);
	await expect.poll(() => timeOf(page)).toBe(77);

	await mockMedia(page, { time: 77, duration: 120 });
	await signalMedia(page);
	await requireHook(page, 'LIBRESTART-LR11');
	await restartButton(page).click();
	await expect.poll(() => timeOf(page)).toBe(0);

	await audio(page).evaluate((el: HTMLAudioElement) => {
		for (const name of ['loadedmetadata', 'durationchange', 'canplay', 'canplaythrough']) {
			el.dispatchEvent(new Event(name));
		}
	});
	await settle(page);

	await check(info, { time: 0, current: 'lr-coral', outcome: okOutcome }, {
		time: await timeOf(page),
		current: await currentQueueId(page),
		outcome: await outcome(page, 'Coral Night')
	});
});

test('LIBRESTART-LR12 a share seek for one track never lands on the next source', async ({ page }, info) => {
	await openLibrary(page, { url: '/library/tracks?track=lr-coral&t=77' });
	await expect(page.getByTestId('library-now-playing')).toContainText('Coral Night');
	await expect.poll(() => timeOf(page)).toBe(77);
	await mockMedia(page, { time: 77, duration: 120 });

	await selectRow(page, 'lr-pine');
	await nextButton(page).click();
	await expect(page.getByTestId('library-now-playing')).toContainText('Pine Morning');
	await mockMedia(page, { time: 12, duration: 200 });
	await signalMedia(page);
	const beforeRestart = await timeOf(page);

	await requireHook(page, 'LIBRESTART-LR12');
	await restartButton(page).click();
	await expect.poll(() => timeOf(page)).toBe(0);

	await check(info, { beforeRestart: 12, time: 0, current: 'lr-pine', outcome: okOutcome }, {
		beforeRestart,
		time: await timeOf(page),
		current: await currentQueueId(page),
		outcome: await outcome(page, 'Pine Morning')
	});
});

test('LIBRESTART-LR13 auth teardown clears restart and pending state; the next account starts clean', async ({ page }, info) => {
	const errors: string[] = [];
	page.on('pageerror', (error) => errors.push(String(error)));
	const payload = await openLibrary(page, { payload: { current: ITEMS } });
	await mountCoral(page);
	await mockMedia(page, { time: 40, duration: 120 });
	await signalMedia(page);
	await requireHook(page, 'LIBRESTART-LR13');
	await restartButton(page).click();
	await expect.poll(() => timeOf(page)).toBe(0);
	const stale = (await audio(page).elementHandle()) as ElementHandle<HTMLAudioElement> | null;

	const otherTab = await page.context().newPage();
	await otherTab.goto('/login');
	await otherTab.evaluate((key) => {
		window.localStorage.setItem(key, 'test-auth-transition');
		window.localStorage.removeItem(key);
	}, 'nntune.library.auth-transition.v1');
	await otherTab.close();
	await expect(page.getByRole('alert')).toContainText(/session changed/i);
	await expect(page.getByTestId('queue-item')).toHaveCount(0);
	const tornDownAudio = await audio(page).count();
	const tornDownState = await hookState(page);
	if (stale) {
		await stale.evaluate((el: HTMLAudioElement) => {
			el.dispatchEvent(new Event('loadedmetadata'));
			el.dispatchEvent(new Event('canplay'));
		}).catch(() => {});
		await settle(page);
	}

	payload.current = NEXT_ACCOUNT;
	await page.getByRole('button', { name: 'Retry' }).click();
	await expect(page.getByTestId('library-list')).toContainText('Bravo Song');
	const staleStatus = await statusText(page);
	await selectRow(page, 'lr-bravo');
	await expect(audio(page)).toHaveCount(1);
	const freshTime = await audio(page).evaluate((el: HTMLAudioElement) => {
		el.dispatchEvent(new Event('loadedmetadata'));
		return el.currentTime;
	});
	await mockMedia(page, { time: 20, duration: 90 });
	await signalMedia(page);
	await restartButton(page).click();
	await expect.poll(() => timeOf(page)).toBe(0);

	await check(info, {
		tornDownAudio: 0,
		tornDownEnabled: false,
		staleClaim: false,
		freshTime: 0,
		time: 0,
		pageErrors: 0,
		outcome: okOutcome
	}, {
		tornDownAudio,
		tornDownEnabled: tornDownState === 'enabled',
		staleClaim: /Coral Night/.test(staleStatus) && SUCCESS.test(staleStatus),
		freshTime,
		time: await timeOf(page),
		pageErrors: errors.length,
		outcome: await outcome(page, 'Bravo Song')
	});
});

test('LIBRESTART-LR18 a near-end restart does not advance or count a completion', async ({ page }, info) => {
	await openLibrary(page);
	await mountCoral(page);
	await selectRow(page, 'lr-pine');
	await mockMedia(page, { time: 119.9, duration: 120 });
	await signalMedia(page);
	await requireHook(page, 'LIBRESTART-LR18');
	const queue = await queueOrder(page);

	await restartButton(page).click();
	await expect.poll(() => timeOf(page)).toBe(0);
	await settle(page);

	await check(info, { time: 0, queue, current: 'lr-coral', outcome: okOutcome }, {
		time: await timeOf(page),
		queue: await queueOrder(page),
		current: await currentQueueId(page),
		outcome: await outcome(page, 'Coral Night')
	});
	await expect(page.getByTestId('library-now-playing')).toContainText('Coral Night');
});
