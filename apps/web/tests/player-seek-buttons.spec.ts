import { expect, test,  type Page } from '@playwright/test';

/**
 * Visible 10-second jump controls over `/demo/player` — acceptance pins.
 *
 * PROTECTED ACCEPTANCE SPEC: the paired builder implements the buttons on
 * this branch but must not edit this file. If a pin conflicts with the
 * merged sources, the builder changes the implementation, not the pin.
 *
 * Contract the build implements (stable case IDs JUMP-01..JUMP-15):
 *
 * Hooks (literal `data-testid`, same convention as the existing player
 * transport hooks — the e2e TESTIDS map does not cover this route):
 *   player-seek-back ...... native <button>, accessible name matching /back 10/i
 *   player-seek-forward ... native <button>, accessible name matching /forward 10/i
 * Both are distinct from Previous/Next track, keyboard-focusable with a
 * visible focus indicator, and usable at 360px width. Native audio
 * controls and every existing hook stay intact.
 *
 * Behavior: each activation moves the CURRENT matching audio element by
 * exactly 10 seconds (SEEK_SECONDS; the constant itself is pinned by
 * src/lib/player/shortcuts.test.ts), clamped to finite duration and
 * zero. No current track, non-finite/negative current time or
 * non-finite duration disables the control or refuses the activation —
 * never a throw through the UI, never fabricated success. Seeks
 * preserve paused/playing intent, playback rate, queue selection and
 * order, and sleep/radio state; they never call play/load, never change
 * source, never advance tracks, never trigger ended handling. Global
 * key semantics and typing/modal guards are unchanged, and no pin
 * depends on Media Session seek or elapsed-time display work.
 *
 * Determinism: every test holds the demo-audio route and stubs
 * play/pause/load (same pending-media harness as the shortcuts suite),
 * then doubles `duration`/`currentTime` per element with
 * `Object.defineProperty` — no real decoder, no sleeps, no network
 * media. CTRL-01/CTRL-02 are controls that pass with and without the
 * feature; they prove the harness, not the feature.
 *
 * RED expectations: without the buttons, JUMP-01..JUMP-14 fail on an
 * assertion naming the missing hook and its next action, while both
 * CTRL controls stay green. JUMP-15 (unchanged key semantics) is green
 * pre-implementation by design — a guard pin, like the shortcuts
 * suite's typing/modal guards — and must stay green after the build.
 * Mutation check: break any single pin (wrong delta, missing clamp,
 * extra play() call, lost disabled state) and exactly its test fails.
 */

type MediaControl = {
	playCalls: number;
	loadCalls: number;
	resolve: () => void;
	reject: () => void;
};

type Calls = { playCalls: number; loadCalls: number };

/** Demo player with synthetic pending media: only fixture events settle playback. */
async function openPlayer(page: Page) {
	await page.route('**/api/demo/audio**', () => {});
	await page.addInitScript(() => {
		sessionStorage.removeItem('nntune:demo-queue:v1');
		const control: MediaControl = {
			playCalls: 0,
			loadCalls: 0,
			resolve: () => {},
			reject: () => {}
		};
		Object.assign(window, { __jumpLifecycle: control });
		HTMLMediaElement.prototype.play = function (): Promise<void> {
			control.playCalls += 1;
			return new Promise<void>((resolve, reject) => {
				control.resolve = resolve;
				control.reject = () => reject(new Error('private decoder details'));
			});
		};
		HTMLMediaElement.prototype.pause = function () {};
		const rawLoad = HTMLMediaElement.prototype.load;
		HTMLMediaElement.prototype.load = function () {
			control.loadCalls += 1;
			return rawLoad.call(this);
		};
	});
	await page.goto('/demo/player');
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
}

async function lifecycleOf(page: Page): Promise<Calls> {
	return page.evaluate(() => {
		const control = (window as unknown as { __jumpLifecycle: MediaControl }).__jumpLifecycle;
		return { playCalls: control.playCalls, loadCalls: control.loadCalls };
	});
}

async function settle(page: Page, mode: 'resolve' | 'reject') {
	await page.evaluate((next) => {
		const control = (window as unknown as { __jumpLifecycle: MediaControl }).__jumpLifecycle;
		control[next]();
	}, mode);
}

async function fireMediaEvent(page: Page, type: string) {
	await page.getByTestId('demo-audio').evaluate((el, name) => {
		// Native play events observe paused=false; pause observes paused=true.
		if (name === 'play' || name === 'pause') {
			Object.defineProperty(el, 'paused', { value: name === 'pause', configurable: true });
		}
		el.dispatchEvent(new Event(name));
	}, type);
}

/** Blur whatever hydrated with focus so no player control holds it. */
async function focusBody(page: Page) {
	await page.evaluate(() => {
		if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
	});
	expect(await page.evaluate(() => document.activeElement === document.body)).toBe(true);
}

/**
 * Deterministic media double on the CURRENT audio element: finite or
 * sentinel duration plus a writable currentTime. Re-apply after any
 * source replacement (track change, retry) recreates the element.
 */
async function mockMedia(page: Page, init: { currentTime: number; duration: number }) {
	await page.getByTestId('demo-audio').evaluate(
		(el: HTMLAudioElement, seed: { currentTime: number; duration: number }) => {
			let time = seed.currentTime;
			Object.defineProperty(el, 'duration', { value: seed.duration, configurable: true });
			Object.defineProperty(el, 'currentTime', {
				get: () => time,
				set: (next: number) => {
					time = next;
				},
				configurable: true
			});
		},
		init
	);
}

async function mediaTime(page: Page): Promise<number> {
	return page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => el.currentTime);
}

/**
 * Presence gate for the new hooks: 'missing' must fail the test with an
 * assertion naming the hook (assertion-RED, never an import/compile
 * failure). Never click a disabled button — Playwright would time out
 * waiting for it to enable instead of testing the no-op path.
 */
async function hookState(page: Page, testid: string): Promise<'missing' | 'disabled' | 'enabled'> {
	const button = page.getByTestId(testid);
	if ((await button.count()) === 0) return 'missing';
	return (await button.isDisabled()) ? 'disabled' : 'enabled';
}

async function requireHook(page: Page, caseId: string, testid: string, label: string) {
	const state = await hookState(page, testid);
	expect(
		state,
		`${caseId}: expected a visible ${label} button (data-testid="${testid}"), found ${state}. ` +
			`Next action: render the button on the demo player transport bar.`
	).not.toBe('missing');
	return state;
}

/** Flush one frame so a refused activation (or a leaked error) can land. */
async function flushFrame(page: Page) {
	await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => done(null))));
}

async function queueOrder(page: Page): Promise<string[]> {
	return page.getByTestId('queue-item').allTextContents();
}

/** Drive the player to paused intent through the real k-toggle transport. */
async function reachPaused(page: Page) {
	await focusBody(page);
	await page.keyboard.press('k');
	await expect(page.getByTestId('player-status')).toHaveText('Status: loading');
	await expect.poll(() => lifecycleOf(page).then((calls) => calls.playCalls)).toBe(1);
	await settle(page, 'resolve');
	await fireMediaEvent(page, 'playing');
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await page.keyboard.press('k');
	await expect(page.getByTestId('player-status')).toHaveText('Status: paused');
}

test('JUMP-03 pointer activates Back 10 seconds under paused intent without extra calls', async ({
	page
}) => {
	await openPlayer(page);
	await mockMedia(page, { currentTime: 30, duration: 120 });
	await reachPaused(page);
	await requireHook(page, 'JUMP-03', 'player-seek-back', 'Back 10 seconds');
	const before = await lifecycleOf(page);
	const order = await queueOrder(page);

	await page.getByTestId('player-seek-back').click();

	await expect
		.poll(() => mediaTime(page), { timeout: 5_000 })
		.toBe(20);
	await expect(page.getByTestId('player-status')).toHaveText('Status: paused');
	await expect(page.getByTestId('now-playing')).toContainText('Demo track');
	expect(await lifecycleOf(page)).toEqual(before);
	expect(await queueOrder(page)).toEqual(order);
	await expect(page.getByTestId('playback-speed')).toHaveValue('1');
});

test('JUMP-06 seeks clamp to zero and finite duration, then no-op at the bounds', async ({
	page
}) => {
	await openPlayer(page);
	await requireHook(page, 'JUMP-06', 'player-seek-back', 'Back 10 seconds');
	await requireHook(page, 'JUMP-06', 'player-seek-forward', 'Forward 10 seconds');

	// Start bound: 3s back lands on 0, and a second Back at 0 is a no-op
	// (disabled there counts as a no-op too).
	await mockMedia(page, { currentTime: 3, duration: 120 });
	const back = page.getByTestId('player-seek-back');
	if (await back.isDisabled()) {
		expect(await mediaTime(page)).toBe(3);
	} else {
		await back.click();
		await expect
			.poll(() => mediaTime(page), { timeout: 5_000 })
			.toBe(0);
	}
	const atZero = await hookState(page, 'player-seek-back');
	if (atZero === 'enabled') {
		const before = await lifecycleOf(page);
		await back.click();
		await flushFrame(page);
		expect(await mediaTime(page)).toBe(0);
		expect(await lifecycleOf(page)).toEqual(before);
	}

	// End bound: 115s forward lands on the 120s duration, then no-ops.
	await mockMedia(page, { currentTime: 115, duration: 120 });
	const forward = page.getByTestId('player-seek-forward');
	if (await forward.isDisabled()) {
		expect(await mediaTime(page)).toBe(115);
	} else {
		await forward.click();
		await expect
			.poll(() => mediaTime(page), { timeout: 5_000 })
			.toBe(120);
	}
	const atEnd = await hookState(page, 'player-seek-forward');
	if (atEnd === 'enabled') {
		const before = await lifecycleOf(page);
		await forward.click();
		await flushFrame(page);
		expect(await mediaTime(page)).toBe(120);
		expect(await lifecycleOf(page)).toEqual(before);
	}
	await expect(page.getByTestId('player-status')).toHaveText('Status: selected');
});

test('JUMP-10 unusable duration or time refuses, and known duration seeks', async ({ page }) => {
	await openPlayer(page);
	await requireHook(page, 'JUMP-10', 'player-seek-back', 'Back 10 seconds');
	await requireHook(page, 'JUMP-10', 'player-seek-forward', 'Forward 10 seconds');
	const errors: string[] = [];
	page.on('pageerror', (error) => errors.push(String(error)));

	// Unknown duration: disabled, or an enabled click that leaves time put.
	await mockMedia(page, { currentTime: 30, duration: Number.NaN });
	await page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => {
		el.dispatchEvent(new Event('loadedmetadata'));
		el.dispatchEvent(new Event('timeupdate'));
	});
	await flushFrame(page);
	if ((await hookState(page, 'player-seek-forward')) === 'enabled') {
		await page.getByTestId('player-seek-forward').click();
		await flushFrame(page);
		expect(await mediaTime(page)).toBe(30);
	}

	// Infinite (live-edge) duration is not a usable finite bound either.
	await mockMedia(page, { currentTime: 30, duration: Number.POSITIVE_INFINITY });
	await page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => {
		el.dispatchEvent(new Event('loadedmetadata'));
	});
	await flushFrame(page);
	if ((await hookState(page, 'player-seek-back')) === 'enabled') {
		await page.getByTestId('player-seek-back').click();
		await flushFrame(page);
		expect(await mediaTime(page)).toBe(30);
	}

	// Non-finite current time refuses the same way.
	await mockMedia(page, { currentTime: Number.NaN, duration: 120 });
	await flushFrame(page);
	if ((await hookState(page, 'player-seek-forward')) === 'enabled') {
		await page.getByTestId('player-seek-forward').click();
		await flushFrame(page);
		expect(await mediaTime(page)).toBeNaN();
	}

	// Duration becoming known enables real seeking on the same element.
	await mockMedia(page, { currentTime: 30, duration: 120 });
	await page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => {
		el.dispatchEvent(new Event('loadedmetadata'));
	});
	const known = await hookState(page, 'player-seek-forward');
	expect(
		known,
		'JUMP-10: expected the forward button to enable once duration is known, found ' +
			`${known}. Next action: refresh availability on loadedmetadata.`
	).toBe('enabled');
	await page.getByTestId('player-seek-forward').click();
	await expect
		.poll(() => mediaTime(page), { timeout: 5_000 })
		.toBe(40);

	expect(errors).toEqual([]);
});

test('JUMP-11 a rejecting seek setter is caught without throwing through the UI', async ({
	page
}) => {
	await openPlayer(page);
	await page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => {
		Object.defineProperty(el, 'duration', { value: 120, configurable: true });
		Object.defineProperty(el, 'currentTime', {
			get: () => 30,
			set: () => {
				throw new DOMException('seek refused by media', 'InvalidStateError');
			},
			configurable: true
		});
	});
	await requireHook(page, 'JUMP-11', 'player-seek-back', 'Back 10 seconds');
	await requireHook(page, 'JUMP-11', 'player-seek-forward', 'Forward 10 seconds');
	const errors: string[] = [];
	page.on('pageerror', (error) => errors.push(String(error)));
	const before = await lifecycleOf(page);

	// Usable-looking media stays enabled: the refusal only surfaces on write.
	await expect(page.getByTestId('player-seek-back')).toBeEnabled();
	await expect(page.getByTestId('player-seek-forward')).toBeEnabled();
	await page.getByTestId('player-seek-back').click();
	await flushFrame(page);
	await page.getByTestId('player-seek-forward').click();
	await flushFrame(page);

	expect(await mediaTime(page)).toBe(30);
	expect(errors).toEqual([]);
	expect(await lifecycleOf(page)).toEqual(before);
	await expect(page.getByTestId('player-status')).toHaveText('Status: selected');
	await expect(page.getByTestId('now-playing')).toContainText('Demo track');
});
