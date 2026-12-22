import { expect, test, type Page } from '@playwright/test';

const LABEL = 'Continue with radio when queue ends';
const PREFERENCE_KEY = 'nntune:radio-continue:v1';
const RESUME_KEY = 'nntune:resume:v1';
type Fault = 'getter' | 'read' | 'write';
type MediaProbe = { plays: number; pauses: number };

test.use({ actionTimeout: 5_000 });

async function openPlayer(page: Page, options: { stored?: string; fault?: Fault } = {}) {
	const errors: string[] = [];
	page.on('pageerror', (error) => errors.push(error.message));
	await page.route('**/api/demo/audio**', () => {});
	await page.addInitScript(({ key, stored, fault }) => {
		const probe = { plays: 0, pauses: 0 };
		Object.assign(window, { __radioChoice: probe });
		HTMLMediaElement.prototype.play = function () {
			probe.plays += 1;
			Object.defineProperty(this, 'paused', { value: false, configurable: true });
			Object.defineProperty(this, 'ended', { value: false, configurable: true });
			return Promise.resolve();
		};
		HTMLMediaElement.prototype.pause = function () {
			probe.pauses += 1;
			Object.defineProperty(this, 'paused', { value: true, configurable: true });
		};
		if (stored !== undefined) localStorage.setItem(key, stored);
		if (fault === 'getter') {
			Object.defineProperty(window, 'localStorage', {
				configurable: true,
				get() { throw new DOMException('Fixture storage blocked', 'SecurityError'); }
			});
		} else if (fault) {
			Storage.prototype[fault === 'read' ? 'getItem' : 'setItem'] = function () {
				throw new DOMException('Fixture storage unavailable', 'QuotaExceededError');
			};
		}
	}, { key: PREFERENCE_KEY, ...options });
	await page.goto('/demo/player?radio-seed=7');
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
	await page.waitForFunction(() => typeof (
		window as unknown as { __levelingProbe?: unknown }
	).__levelingProbe === 'function');
	return errors;
}

function preference(page: Page) {
	return page.getByRole('checkbox', { name: LABEL, exact: true });
}

async function mediaProbe(page: Page): Promise<MediaProbe> {
	return page.evaluate(() => ({ ...(
		window as unknown as { __radioChoice: MediaProbe }
	).__radioChoice }));
}

async function naturalEnd(page: Page) {
	await page.getByTestId('demo-audio').evaluate((audio) => {
		Object.defineProperty(audio, 'paused', { value: true, configurable: true });
		Object.defineProperty(audio, 'ended', { value: true, configurable: true });
		audio.dispatchEvent(new Event('pause'));
		audio.dispatchEvent(new Event('ended'));
	});
}

async function selectTrack(page: Page, id = 'third-light', title = 'Third Light') {
	await page.getByTestId(`queue-select-${id}`).click();
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await expect(page.getByTestId('now-playing')).toContainText(title);
}

async function expectStopped(page: Page, plays: number, status = 'ended') {
	await page.waitForTimeout(150);
	await expect(page.getByTestId('player-status')).toHaveText(`Status: ${status}`);
	await expect(page.getByTestId('radio-badge')).toHaveCount(0);
	await expect(page.getByTestId('now-playing')).toContainText('Third Light');
	expect((await mediaProbe(page)).plays).toBe(plays);
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
}

async function storageSnapshot(page: Page) {
	return page.evaluate(() => ({ local: { ...localStorage }, session: { ...sessionStorage } }));
}

test('RC-03 restored false finishes the chosen queue without another play request', async ({ page }) => {
	await openPlayer(page, { stored: 'false' });
	await selectTrack(page, 'demo-track', 'Demo track');
	for (const title of ['Second Signal', 'Third Light']) {
		await naturalEnd(page);
		await expect(page.getByTestId('now-playing')).toContainText(title);
		await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	}
	const before = (await mediaProbe(page)).plays;
	await naturalEnd(page);
	await expectStopped(page, before);
	await expect(preference(page)).not.toBeChecked();
	await naturalEnd(page);
	await expectStopped(page, before);
});

test('RC-04 choice persists only a boolean and reload restores both values without autoplay', async ({ page }) => {
	await openPlayer(page);
	await page.waitForTimeout(150);
	const before = await storageSnapshot(page);
	await preference(page).uncheck();
	await expect.poll(() => page.evaluate((key) => localStorage.getItem(key), PREFERENCE_KEY)).toBe('false');
	const after = await storageSnapshot(page);
	expect(after.session).toEqual(before.session);
	const { [PREFERENCE_KEY]: value, ...unrelated } = after['local'];
	const { [PREFERENCE_KEY]: _previous, ...previousUnrelated } = before['local'];
	expect(value).toBe('false');
	expect(unrelated).toEqual(previousUnrelated);
	await page.reload();
	await expect(preference(page)).not.toBeChecked();
	expect((await mediaProbe(page)).plays).toBe(0);
	await selectTrack(page);
	const beforeEnd = (await mediaProbe(page)).plays;
	await naturalEnd(page);
	await expectStopped(page, beforeEnd);
	await preference(page).check();
	await expect.poll(() => page.evaluate((key) => localStorage.getItem(key), PREFERENCE_KEY)).toBe('true');
	await page.reload();
	await expect(preference(page)).toBeChecked();
	expect((await mediaProbe(page)).plays).toBe(0);
	await selectTrack(page);
	await naturalEnd(page);
	await expect(page.getByTestId('radio-badge')).toBeVisible();
});

test('RC-08 disabling during radio is not Stop radio and does not interrupt subsequent radio tracks', async ({ page }) => {
	await openPlayer(page);
	await selectTrack(page);
	await naturalEnd(page);
	await expect(page.getByTestId('radio-badge')).toBeVisible();
	const title = await page.getByTestId('now-playing').innerText();
	const before = await mediaProbe(page);
	await preference(page).uncheck();
	await page.waitForTimeout(150);
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await expect(page.getByTestId('radio-badge')).toBeVisible();
	await expect(page.getByTestId('now-playing')).toHaveText(title);
	expect(await mediaProbe(page)).toEqual(before);
	await naturalEnd(page);
	await expect(page.getByTestId('radio-badge')).toBeVisible();
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	expect((await mediaProbe(page)).plays).toBe(before.plays + 1);
	await page.getByTestId('radio-stop').click();
	const stopped = (await mediaProbe(page)).plays;
	await preference(page).check();
	await naturalEnd(page);
	await page.waitForTimeout(150);
	await expect(page.getByTestId('player-status')).toHaveText('Status: ended');
	await expect(page.getByTestId('radio-badge')).toHaveCount(0);
	expect((await mediaProbe(page)).plays).toBe(stopped);
});

test('RC-12 disabling radio must not skip clearing the completed track resume position', async ({ page }) => {
	await openPlayer(page, { stored: 'false' });
	await selectTrack(page);
	await page.getByTestId('demo-audio').evaluate((audio: HTMLAudioElement) => {
		audio.currentTime = 42;
		audio.dispatchEvent(new Event('timeupdate'));
	});
	await page.evaluate((key) => localStorage.setItem(key, '{"third-light":42}'), RESUME_KEY);
	await naturalEnd(page);
	await page.getByTestId('player-prev').click();
	await selectTrack(page);
	expect(await page.getByTestId('demo-audio').evaluate((audio: HTMLAudioElement) => audio.currentTime)).toBe(0);
	const saved = await page.evaluate((key) => JSON.parse(localStorage.getItem(key) ?? '{}'), RESUME_KEY);
	expect(saved['third-light']).toBeUndefined();
});
