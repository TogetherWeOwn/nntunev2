import { expect, test,  type Page } from '@playwright/test';

type MediaControl = {
	playCalls: number;
	loadCalls: number;
	resolve: () => void;
	reject: () => void;
};

type Calls = { playCalls: number; loadCalls: number };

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
		if (name === 'play' || name === 'pause') {
			Object.defineProperty(el, 'paused', { value: name === 'pause', configurable: true });
		}
		el.dispatchEvent(new Event(name));
	}, type);
}

async function focusBody(page: Page) {
	await page.evaluate(() => {
		if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
	});
	expect(await page.evaluate(() => document.activeElement === document.body)).toBe(true);
}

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
 * Never click a disabled button — Playwright would time out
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

async function flushFrame(page: Page) {
	await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => done(null))));
}

async function queueOrder(page: Page): Promise<string[]> {
	return page.getByTestId('queue-item').allTextContents();
}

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

test('JUMP-10 unusable duration or time refuses, and known duration seeks', async ({ page }) => {
	await openPlayer(page);
	await requireHook(page, 'JUMP-10', 'player-seek-back', 'Back 10 seconds');
	await requireHook(page, 'JUMP-10', 'player-seek-forward', 'Forward 10 seconds');
	const errors: string[] = [];
	page.on('pageerror', (error) => errors.push(String(error)));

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

	await mockMedia(page, { currentTime: Number.NaN, duration: 120 });
	await flushFrame(page);
	if ((await hookState(page, 'player-seek-forward')) === 'enabled') {
		await page.getByTestId('player-seek-forward').click();
		await flushFrame(page);
		expect(await mediaTime(page)).toBeNaN();
	}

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
