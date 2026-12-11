import { expect, test, type Page } from '@playwright/test';

const STATIC_TITLE = 'NNTune — player resilience demo';
const DEMO_TITLE = 'Demo track — Fixture Band';
const SECOND_TITLE = 'Second Signal — Fixture Band';
const THIRD_TITLE = 'Third Light — Session Players';

const KNOWN_LOCAL_KEYS = [
	'nntune:sound-preference:v1',
	'nntune:playback-speed:v1',
	'nntune:resume:v1',
	'nntune:radio-continue:v1',
	'nntune.leveling.enabled'
];
const KNOWN_SESSION_KEYS = ['nntune:demo-queue:v1', 'nntune:demo-recently-played:v1'];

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

async function nativeResume(page: Page): Promise<void> {
	await page.getByTestId('demo-audio').evaluate((el) => {
		Object.defineProperty(el, 'paused', { value: false, configurable: true });
		Object.defineProperty(el, 'ended', { value: false, configurable: true });
		el.dispatchEvent(new Event('play'));
		el.dispatchEvent(new Event('playing'));
	});
}

async function focusAndDom(page: Page): Promise<{ active: string | null; nodes: number }> {
	return page.evaluate(() => ({
		active: (document.activeElement as HTMLElement | null)?.getAttribute('data-testid'),
		nodes: document.querySelectorAll('*').length
	}));
}

test('TT-B-04 resuming clears the paused suffix', async ({ page }) => {
	await openPlayer(page);
	await page.getByTestId('queue-select-second-signal').click();
	await page.keyboard.press('k');
	await expect(page).toHaveTitle(`${SECOND_TITLE} (paused)`);

	await page.keyboard.press('k');

	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await expect(page).toHaveTitle(SECOND_TITLE);
});

test('TT-B-05 Next and Previous swap to the new track title, never stale', async ({
	page
}) => {
	await openPlayer(page);
	await page.getByTestId('queue-select-second-signal').click();
	await expect(page).toHaveTitle(SECOND_TITLE);

	await page.getByTestId('player-next').click();

	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await expect(page.getByTestId('now-playing')).toContainText('Third Light');
	await expect(page).toHaveTitle(THIRD_TITLE);

	await page.getByTestId('player-prev').click();

	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await expect(page).toHaveTitle(SECOND_TITLE);
});

test('TT-B-06 error keeps the suffixed title; retry clears it on recovery', async ({
	page
}) => {
	await page.route('**/api/demo/audio**', () => {});
	await page.addInitScript(() => {
		const control = { mode: 'reject' };
		(window as unknown as { __playMode: { mode: string } }).__playMode = control;
		HTMLMediaElement.prototype.play = function () {
			if (control.mode === 'reject') return Promise.reject(new Error('fixture boom'));
			return Promise.resolve();
		};
		HTMLMediaElement.prototype.pause = function () {};
	});
	await page.goto('/demo/player');
	await expect(page.getByTestId('queue-item')).toHaveCount(3);

	await page.getByTestId('queue-select-second-signal').click();

	await expect(page.getByTestId('player-error')).toBeVisible();
	await expect(page).toHaveTitle(`${SECOND_TITLE} (paused)`);

	await page.evaluate(() => {
		(window as unknown as { __playMode: { mode: string } }).__playMode.mode = 'resolve';
	});
	await page.getByTestId('player-retry').click();
	await page.getByTestId('demo-audio').evaluate((el) => {
		el.dispatchEvent(new Event('playing'));
	});

	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await expect(page).toHaveTitle(SECOND_TITLE);
});

test('TT-B-07 natural end advances the title to the next track', async ({ page }) => {
	await openPlayer(page);
	await page.getByTestId('queue-select-demo-track').click();
	await expect(page).toHaveTitle(DEMO_TITLE);

	await naturalEnd(page);

	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await expect(page).toHaveTitle(SECOND_TITLE);
});

test('TT-B-08 explicit Next past the queue end keeps the last track paused title', async ({
	page
}) => {
	await openPlayer(page);
	await page.getByTestId('queue-select-third-light').click();
	await expect(page).toHaveTitle(THIRD_TITLE);

	await page.getByTestId('player-next').click();

	await expect(page.getByTestId('player-status')).toHaveText('Status: ended');
	await expect(page).toHaveTitle(`${THIRD_TITLE} (paused)`);
});

test('TT-B-09 clearing the queue restores the exact static title; re-add brings the track back', async ({
	page
}) => {
	await openPlayer(page);
	await page.getByTestId('queue-select-demo-track').click();
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');

	await page.getByTestId('queue-clear').click();

	await expect(page.getByTestId('player-status')).toHaveText('Status: empty');
	await expect(page).toHaveTitle(STATIC_TITLE);

	await page.getByTestId('queue-add-demo-track').click();

	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await expect(page).toHaveTitle(DEMO_TITLE);
});

test('TT-B-10 rapid swaps end on the latest track, never a stale title', async ({
	page
}) => {
	await openPlayer(page);

	await page.getByTestId('queue-select-second-signal').click();
	await page.getByTestId('queue-select-third-light').click();
	await page.getByTestId('queue-select-demo-track').click();

	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await expect(page.getByTestId('now-playing')).toContainText('Demo track');
	await expect(page).toHaveTitle(DEMO_TITLE);
});

test('TT-B-11 title-only transitions move no focus and change no DOM (GREEN control)', async ({
	page
}) => {
	await openPlayer(page);
	await page.getByTestId('queue-select-second-signal').click();
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await page.getByTestId('player-next').focus();
	const before = await focusAndDom(page);
	expect(before.active).toBe('player-next');

	await page.getByTestId('demo-audio').evaluate((el) => {
		Object.defineProperty(el, 'paused', { value: true, configurable: true });
		el.dispatchEvent(new Event('pause'));
	});
	await expect(page.getByTestId('player-status')).toHaveText('Status: paused');
	expect(await focusAndDom(page)).toEqual(before);

	await nativeResume(page);
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	expect(await focusAndDom(page)).toEqual(before);
});

test('TT-B-12 title flows make zero network calls and add zero storage keys (GREEN control)', async ({
	page
}) => {
	const calls: { method: string; url: string; resourceType: string }[] = [];
	page.on('request', (request) => {
		calls.push({ method: request.method(), url: request.url(), resourceType: request.resourceType() });
	});
	await openPlayer(page);
	await page.getByTestId('queue-select-second-signal').click();
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await page.keyboard.press('k');
	await expect(page.getByTestId('player-status')).toHaveText('Status: paused');
	await page.keyboard.press('k');
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await page.getByTestId('player-next').click();
	await expect(page.getByTestId('now-playing')).toContainText('Third Light');

	await page.waitForTimeout(250);

	expect(calls.length).toBeGreaterThan(0);
	const origin = new URL(page.url()).origin;
	for (const call of calls) {
		expect(call.url.startsWith(`${origin}/`)).toBe(true);
		expect(call.method).toBe('GET');
		expect(['xhr', 'fetch']).not.toContain(call.resourceType);
	}
	expect(calls.some((call) => call.resourceType === 'xhr' || call.resourceType === 'fetch')).toBe(
		false
	);

	const keys = await page.evaluate(() => ({
		localKeys: Object.keys(localStorage),
		session: Object.keys(sessionStorage)
	}));
	for (const key of keys.localKeys) {
		expect(KNOWN_LOCAL_KEYS, `unexpected localStorage key from title flows: ${key}`).toContain(
			key
		);
	}
	for (const key of keys.session) {
		expect(KNOWN_SESSION_KEYS, `unexpected sessionStorage key from title flows: ${key}`).toContain(
			key
		);
	}
});

test('TT-B-13 a radio track shows its formatted title like any explicit play', async ({
	page
}) => {
	await openPlayer(page, '/demo/player?radio-seed=7');
	await page.getByTestId('queue-select-demo-track').click();
	await naturalEnd(page);
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await naturalEnd(page);
	await expect(page.getByTestId('now-playing')).toContainText('Third Light');
	await naturalEnd(page);
	await expect(page.getByTestId('radio-badge')).toContainText('Radio');
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');

	const nowPlaying = (await page.getByTestId('now-playing').textContent()) ?? '';
	const match = /^(?:Now playing|Selected): (.+)$/.exec(nowPlaying.trim());
	expect(match, `unparsable now-playing text: ${JSON.stringify(nowPlaying)}`).not.toBeNull();
	await expect(page).toHaveTitle(match?.[1] ?? 'impossible-title-Colorado');
});

test('TT-B-14 title flows throw no uncaught page errors (GREEN control)', async ({
	page
}) => {
	const errors: string[] = [];
	page.on('pageerror', (error) => errors.push(String(error)));
	await openPlayer(page);
	await page.getByTestId('queue-select-second-signal').click();
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await page.keyboard.press('k');
	await expect(page.getByTestId('player-status')).toHaveText('Status: paused');
	expect(errors).toEqual([]);
});
