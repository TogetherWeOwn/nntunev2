import { expect, test, type Page } from '@playwright/test';

const RAW_ERROR_SENTINEL = 'RAW_BOOM_SENTINEL_7f3a';

type PlayMode = 'resolve' | 'reject' | 'pending';

interface PlayControl {
	mode: PlayMode;
	calls: (string | null)[];
	pending: { resolve: () => void; reject: (reason: Error) => void }[];
}

async function openPlayer(page: Page, mode: PlayMode): Promise<void> {
	await page.addInitScript(
		({ initialMode, sentinel }) => {
			const control: PlayControl = { mode: initialMode, calls: [], pending: [] };
			(window as unknown as { __playControl: PlayControl }).__playControl = control;
			HTMLMediaElement.prototype.play = function play() {
				control.calls.push(this.getAttribute('src'));
				if (control.mode === 'reject') {
					const error = new Error(sentinel);
					error.name = 'NotSupportedError';
					return Promise.reject(error);
				}
				if (control.mode === 'pending') {
					return new Promise<void>((resolve, reject) => {
						control.pending.push({ resolve, reject: (reason) => reject(reason) });
					});
				}
				return Promise.resolve();
			};
			HTMLMediaElement.prototype.pause = function pause() {};
		},
		{ initialMode: mode, sentinel: RAW_ERROR_SENTINEL }
	);
	await page.goto('/demo/player');
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
}

async function setPlayMode(page: Page, mode: PlayMode): Promise<void> {
	await page.evaluate((next) => {
		(window as unknown as { __playControl: PlayControl }).__playControl.mode = next;
	}, mode);
}

async function playCallCount(page: Page): Promise<number> {
	return page.evaluate(
		() => (window as unknown as { __playControl: PlayControl }).__playControl.calls.length
	);
}

async function fireAudioEvent(page: Page, type: 'playing' | 'pause' | 'error'): Promise<void> {
	await page.getByTestId('demo-audio').evaluate((el, eventType) => {
		el.dispatchEvent(new Event(eventType));
	}, type);
}

test('selecting a track does not claim playing until playback actually starts', async ({ page }) => {
	await openPlayer(page, 'pending');

	await page.getByTestId('queue-select-second-signal').click();
	await expect.poll(() => playCallCount(page)).toBe(1);

	await expect(page.getByTestId('player-status')).not.toContainText(/playing/i);
	await expect(
		page.locator('[data-testid="queue-item"][data-track-id="second-signal"]')
	).not.toContainText('(playing)');

	await page.evaluate(() => {
		const control = (window as unknown as { __playControl: PlayControl }).__playControl;
		control.pending.shift()?.resolve();
	});
	await fireAudioEvent(page, 'playing');

	await expect(page.getByTestId('player-status')).toContainText(/playing/i);
	await expect(
		page.locator('[data-testid="queue-item"][data-track-id="second-signal"]')
	).toContainText('(playing)');

	await fireAudioEvent(page, 'pause');
	await expect(page.getByTestId('player-status')).toContainText(/paused/i);
	await expect(page.getByTestId('player-status')).not.toContainText(/playing/i);
	await expect(
		page.locator('[data-testid="queue-item"][data-track-id="second-signal"]')
	).not.toContainText('(playing)');
});

test('a rejected play shows a generic accessible error with an explicit retry that can succeed', async ({
	page
}) => {
	await openPlayer(page, 'reject');

	await page.getByTestId('queue-select-demo-track').click();
	await expect.poll(() => playCallCount(page)).toBe(1);

	const error = page.getByTestId('player-error');
	await expect(error).toBeVisible();
	await expect(error).toHaveAttribute('role', 'alert');
	await expect(error).toContainText(/couldn’t play|could not play|unable to play|playback failed/i);
	await expect(error).not.toContainText(RAW_ERROR_SENTINEL);
	await expect(error).not.toContainText('NotSupportedError');
	await expect(page.getByTestId('player-status')).not.toContainText(/playing/i);

	await page.waitForTimeout(300);
	expect(await playCallCount(page)).toBe(1);

	await setPlayMode(page, 'resolve');
	const retry = page.getByTestId('player-retry');
	await expect(retry).toBeVisible();
	await expect(retry).toHaveAccessibleName(/retry/i);
	await retry.click();
	await expect.poll(() => playCallCount(page)).toBe(2);
	await fireAudioEvent(page, 'playing');

	await expect(error).toHaveCount(0);
	await expect(page.getByTestId('player-status')).toContainText(/playing/i);
});

test('a delayed rejection from a superseded track does not flag an error on the new track', async ({
	page
}) => {
	await openPlayer(page, 'pending');

	await page.getByTestId('queue-select-demo-track').click();
	await expect.poll(() => playCallCount(page)).toBe(1);

	await setPlayMode(page, 'resolve');
	await page.getByTestId('player-next').click();
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await fireAudioEvent(page, 'playing');
	await expect(page.getByTestId('player-status')).toContainText(/playing/i);

	await page.evaluate((sentinel) => {
		const control = (window as unknown as { __playControl: PlayControl }).__playControl;
		const error = new Error(sentinel);
		error.name = 'AbortError';
		control.pending.shift()?.reject(error);
	}, RAW_ERROR_SENTINEL);
	await page.waitForTimeout(200);

	await expect(page.getByTestId('player-error')).toHaveCount(0);
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await expect(page.getByTestId('player-status')).toContainText(/playing/i);
});
