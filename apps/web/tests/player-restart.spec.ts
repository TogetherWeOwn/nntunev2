import { expect, test, type ElementHandle, type Page } from '@playwright/test';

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
		Object.assign(window, { __restartLifecycle: control });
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
		const control = (window as unknown as { __restartLifecycle: MediaControl }).__restartLifecycle;
		return { playCalls: control.playCalls, loadCalls: control.loadCalls };
	});
}

async function settle(page: Page, mode: 'resolve' | 'reject') {
	await page.evaluate((next) => {
		const control = (window as unknown as { __restartLifecycle: MediaControl }).__restartLifecycle;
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

/** Never click a disabled button: Playwright would time out waiting for it to enable instead of testing the no-op path. */
async function hookState(page: Page): Promise<'missing' | 'disabled' | 'enabled'> {
	const button = page.getByTestId('player-restart');
	if ((await button.count()) === 0) return 'missing';
	return (await button.isDisabled()) ? 'disabled' : 'enabled';
}

async function requireHook(page: Page, caseId: string) {
	const state = await hookState(page);
	expect(
		state,
		`${caseId}: expected a visible Restart track button (data-testid="player-restart"), found ${state}. ` +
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

test('RESTART-08 unusable duration or time refuses, and known duration restarts', async ({
	page
}) => {
	await openPlayer(page);
	await requireHook(page, 'RESTART-08');
	const errors: string[] = [];
	page.on('pageerror', (error) => errors.push(String(error)));

	await mockMedia(page, { currentTime: 30, duration: Number.NaN });
	await page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => {
		el.dispatchEvent(new Event('loadedmetadata'));
		el.dispatchEvent(new Event('timeupdate'));
	});
	await flushFrame(page);
	if ((await hookState(page)) === 'enabled') {
		await page.getByTestId('player-restart').click();
		await flushFrame(page);
		expect(await mediaTime(page)).toBe(30);
	}

	await mockMedia(page, { currentTime: 30, duration: Number.POSITIVE_INFINITY });
	await page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => {
		el.dispatchEvent(new Event('loadedmetadata'));
	});
	await flushFrame(page);
	if ((await hookState(page)) === 'enabled') {
		await page.getByTestId('player-restart').click();
		await flushFrame(page);
		expect(await mediaTime(page)).toBe(30);
	}

	await mockMedia(page, { currentTime: Number.NaN, duration: 120 });
	await flushFrame(page);
	if ((await hookState(page)) === 'enabled') {
		await page.getByTestId('player-restart').click();
		await flushFrame(page);
		expect(await mediaTime(page)).toBeNaN();
	}

	await mockMedia(page, { currentTime: 30, duration: 120 });
	await page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => {
		el.dispatchEvent(new Event('loadedmetadata'));
	});
	const known = await hookState(page);
	expect(
		known,
		'RESTART-08: expected the restart button to enable once duration is known, found ' +
			`${known}. Next action: refresh availability on loadedmetadata.`
	).toBe('enabled');
	await page.getByTestId('player-restart').click();
	await expect.poll(() => mediaTime(page), { timeout: 5_000 }).toBe(0);

	expect(errors).toEqual([]);
});

test('RESTART-10 restarts follow the current element across source replacement, stale events ignored', async ({
	page
}) => {
	await openPlayer(page);
	await mockMedia(page, { currentTime: 30, duration: 120 });
	await requireHook(page, 'RESTART-10');
	const stale = (await page
		.getByTestId('demo-audio')
		.elementHandle()) as ElementHandle<HTMLAudioElement> | null;
	expect(stale, 'RESTART-10: expected a demo audio element before navigating').not.toBeNull();
	if (!stale) return;

	await stale.evaluate((el: HTMLAudioElement) => {
		(el as unknown as { __restartMarker?: boolean }).__restartMarker = true;
	});

	await page.getByTestId('player-next').click();
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	const replaced = await page
		.getByTestId('demo-audio')
		.evaluate(
			(el: HTMLAudioElement) =>
				(el as unknown as { __restartMarker?: boolean }).__restartMarker ?? false
		);
	expect(
		replaced,
		'RESTART-10: expected track navigation to swap in a fresh audio element.'
	).toBe(false);

	await mockMedia(page, { currentTime: 50, duration: 200 });
	const before = await lifecycleOf(page);
	await page.getByTestId('player-restart').click();
	await expect.poll(() => mediaTime(page), { timeout: 5_000 }).toBe(0);
	expect(
		await stale.evaluate((el: HTMLAudioElement) => el.currentTime),
		'RESTART-10: the detached element moved — restarts must target the current one.'
	).toBe(30);

	await stale.evaluate((el: HTMLAudioElement) => {
		Object.defineProperty(el, 'duration', { value: Number.NaN, configurable: true });
		el.dispatchEvent(new Event('loadedmetadata'));
		el.dispatchEvent(new Event('error'));
		el.dispatchEvent(new Event('ended'));
	});
	await flushFrame(page);
	await expect(page.getByTestId('player-restart')).toBeEnabled();
	await page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => {
		el.currentTime = 80;
	});
	await expect.poll(() => mediaTime(page)).toBe(80);
	await page.getByTestId('player-restart').click();
	await expect.poll(() => mediaTime(page), { timeout: 5_000 }).toBe(0);
	expect(await lifecycleOf(page)).toEqual(before);
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await expect(page.getByTestId('radio-badge')).toHaveCount(0);
});

test('RESTART-12 restarts preserve rate, queue, sleep, recents and status without ended behavior', async ({
	page
}) => {
	await openPlayer(page);
	await page.getByTestId('playback-speed').selectOption('1.5');
	await page.getByTestId('sleep-timer-set-duration').click();
	await expect(page.getByTestId('sleep-timer-status')).toHaveText('Sleep in 15 minutes');
	await mockMedia(page, { currentTime: 30, duration: 120 });
	await requireHook(page, 'RESTART-12');
	const before = await lifecycleOf(page);
	const order = await queueOrder(page);
	const recentCount = await page.getByTestId('recent-item').count();

	await page.getByTestId('player-restart').click();
	await expect.poll(() => mediaTime(page), { timeout: 5_000 }).toBe(0);

	expect(await lifecycleOf(page)).toEqual(before);
	expect(await queueOrder(page)).toEqual(order);
	await expect(page.getByTestId('now-playing')).toContainText('Demo track');
	await expect(page.getByTestId('playback-speed')).toHaveValue('1.5');
	expect(await page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => el.playbackRate)).toBe(
		1.5
	);
	await expect(page.getByTestId('sleep-timer-status')).toHaveText('Sleep in 15 minutes');
	await expect(page.getByTestId('player-status')).toHaveText('Status: selected');
	await expect(page.getByTestId('radio-badge')).toHaveCount(0);
	expect(await page.getByTestId('recent-item').count()).toBe(recentCount);
});

test('RESTART-13 the 0 shortcut restarts mid-track under paused and playing intent', async ({
	page
}) => {
	await openPlayer(page);
	await mockMedia(page, { currentTime: 45, duration: 120 });
	await reachPaused(page);
	await focusBody(page);
	const pausedCalls = await lifecycleOf(page);

	await page.keyboard.press('0');

	await expect
		.poll(() => mediaTime(page), { timeout: 5_000 })
		.toBe(0);
	await expect(page.getByTestId('player-status')).toHaveText('Status: paused');
	expect(await lifecycleOf(page)).toEqual(pausedCalls);

	await page.keyboard.press('k');
	await expect(page.getByTestId('player-status')).toHaveText('Status: loading');
	await settle(page, 'resolve');
	await fireMediaEvent(page, 'playing');
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => {
		el.currentTime = 60;
	});
	await expect.poll(() => mediaTime(page)).toBe(60);
	await page.getByTestId('seek-storm').focus();
	const playingCalls = await lifecycleOf(page);
	await page.keyboard.press('0');
	await expect
		.poll(() => mediaTime(page), { timeout: 5_000 })
		.toBe(0);
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	expect(await lifecycleOf(page)).toEqual(playingCalls);
	await expect(page.getByTestId('now-playing')).toContainText('Demo track');
});

test('RESTART-14 the 0 shortcut is inert while typing, modal or modified', async ({ page }) => {
	await openPlayer(page);
	await mockMedia(page, { currentTime: 45, duration: 120 });

	await page.getByTestId('sleep-timer-minutes').focus();
	await page.keyboard.press('0');
	await flushFrame(page);
	expect(await mediaTime(page)).toBe(45);

	await page.evaluate(() => {
		const host = document.querySelector('main');
		if (!host) throw new Error('demo main missing');
		host.insertAdjacentHTML(
			'beforeend',
			'<input data-testid="probe-input" aria-label="probe input" />' +
				'<textarea data-testid="probe-textarea" aria-label="probe textarea"></textarea>' +
				'<div data-testid="probe-editable" contenteditable="true" aria-label="probe editable"></div>'
		);
	});
	for (const testid of ['probe-input', 'probe-textarea', 'probe-editable']) {
		const field = page.getByTestId(testid);
		await field.focus();
		await expect(field).toBeFocused();
		await page.keyboard.press('0');
		if (testid === 'probe-editable') {
			await expect(field).toHaveText('0');
		} else {
			await expect(field).toHaveValue('0');
		}
		expect(await mediaTime(page)).toBe(45);
	}

	await page.evaluate(() => {
		const dialog = document.createElement('dialog');
		dialog.setAttribute('data-testid', 'probe-dialog');
		dialog.innerHTML = '<button data-testid="probe-dialog-ok">OK</button>';
		document.querySelector('main')?.append(dialog);
		dialog.showModal();
		dialog.querySelector('button')?.focus();
	});
	await expect(page.getByTestId('probe-dialog')).toBeVisible();
	await page.keyboard.press('0');
	await flushFrame(page);
	expect(await mediaTime(page)).toBe(45);
	const probe = await page.evaluate(() => {
		const dialog = document.querySelector<HTMLDialogElement>('[data-testid="probe-dialog"]');
		return { open: dialog?.open ?? false, inside: dialog?.contains(document.activeElement) ?? false };
	});
	expect(probe).toEqual({ open: true, inside: true });
	await page.evaluate(() => {
		document.querySelector<HTMLDialogElement>('[data-testid="probe-dialog"]')?.close();
	});

	// Modified chords never restart: dispatched, not pressed, so no browser
	// chrome accelerator (zoom reset on Ctrl+0) can fire; the page only sees
	// the keydown either way.
	await focusBody(page);
	await page.evaluate(() => {
		for (const init of [
			{ key: '0', ctrlKey: true },
			{ key: '0', altKey: true },
			{ key: '0', metaKey: true }
		] as KeyboardEventInit[]) {
			window.dispatchEvent(new KeyboardEvent('keydown', { ...init, bubbles: true }));
		}
	});
	await flushFrame(page);
	expect(await mediaTime(page)).toBe(45);
	await expect(page.getByTestId('player-status')).toHaveText('Status: selected');
	await expect(page.getByTestId('now-playing')).toContainText('Demo track');
	await expect.poll(() => lifecycleOf(page).then((calls) => calls.playCalls)).toBe(0);
});
