import { expect, test, type Page } from '@playwright/test';

async function openPlayer(page: Page) {
	await page.route('**/api/demo/audio**', () => {});
	await page.addInitScript(() => {
		sessionStorage.removeItem('nntune:demo-queue:v1');
		const control = { playCalls: 0, resolve: () => {}, reject: () => {} };
		Object.assign(window, { __shortcutsLifecycle: control });
		HTMLMediaElement.prototype.play = function (): Promise<void> {
			control.playCalls += 1;
			return new Promise<void>(() => {});
		};
		HTMLMediaElement.prototype.pause = function () {};
	});
	await page.goto('/demo/player');
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
}

test('role=dialog guards visible modals without breaking shortcuts when hidden', async ({ page }) => {
	const errors: string[] = [];
	page.on('pageerror', (error) => errors.push(error.message));
	await openPlayer(page);
	await page.evaluate(() => {
		const dialog = document.createElement('div');
		dialog.setAttribute('role', 'dialog');
		dialog.setAttribute('data-testid', 'role-dialog-probe');
		dialog.textContent = 'Confirmation';
		dialog.hidden = true;
		document.querySelector('main')?.append(dialog);
	});
	const audio = page.getByTestId('demo-audio');
	const probe = page.getByTestId('role-dialog-probe');

	await page.keyboard.press('m');
	await expect.poll(() => audio.evaluate((el: HTMLAudioElement) => el.muted)).toBe(true);

	await probe.evaluate((el: HTMLElement) => { el.hidden = false; });
	await expect(probe).toBeVisible();
	for (const key of ['k', 'n', 'p', 'j', 'l', 'm', '?']) await page.keyboard.press(key);
	await expect(page.getByTestId('player-status')).toHaveText('Status: selected');
	await expect(page.getByTestId('now-playing')).toContainText('Demo track');
	await expect.poll(() => audio.evaluate((el: HTMLAudioElement) => el.muted)).toBe(true);
	await expect(page.getByTestId('shortcuts-dialog')).toHaveCount(0);

	await probe.evaluate((el: HTMLElement) => { el.hidden = true; });
	await page.keyboard.press('m');
	await expect.poll(() => audio.evaluate((el: HTMLAudioElement) => el.muted)).toBe(false);
	expect(errors).toEqual([]);
});

test('mute persists across track changes', async ({ page }) => {
	await openPlayer(page);
	await page.evaluate(() => {
		if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
	});
	const audio = page.getByTestId('demo-audio');

	await page.keyboard.press('m');
	await expect.poll(() => audio.evaluate((el: HTMLAudioElement) => el.muted)).toBe(true);

	// The track change recreates the keyed audio element; the now-playing
	// assertion proves the new track rendered before mute is re-checked.
	await page.keyboard.press('n');
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await expect.poll(() => audio.evaluate((el: HTMLAudioElement) => el.muted)).toBe(true);

	await page.keyboard.press('m');
	await expect.poll(() => audio.evaluate((el: HTMLAudioElement) => el.muted)).toBe(false);
});

test('mute shortcut follows native control changes', async ({ page }) => {
	await openPlayer(page);
	await page.evaluate(() => {
		if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
	});
	const audio = page.getByTestId('demo-audio');

	// Muting through native controls fires volumechange, which the
	// shortcut state must absorb so the next `m` unmutes instead of
	// re-applying stale state.
	await audio.evaluate((el: HTMLAudioElement) => {
		el.muted = true;
	});
	await expect.poll(() => audio.evaluate((el: HTMLAudioElement) => el.muted)).toBe(true);

	await page.keyboard.press('m');
	await expect.poll(() => audio.evaluate((el: HTMLAudioElement) => el.muted)).toBe(false);
});
