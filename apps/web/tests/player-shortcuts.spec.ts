import { expect, test, type Page } from '@playwright/test';

type PendingControl = {
	playCalls: number;
	resolve: () => void;
	reject: () => void;
};

function lifecycleOf(page: Page) {
	return page.evaluate(
		() =>
			(
				window as unknown as {
					__shortcutsLifecycle: PendingControl;
				}
			).__shortcutsLifecycle.playCalls
	);
}

async function openPlayer(page: Page) {
	await page.route('**/api/demo/audio**', () => {});
	await page.addInitScript(() => {
		sessionStorage.removeItem('nntune:demo-queue:v1');
		const control: PendingControl = {
			playCalls: 0,
			resolve: () => {},
			reject: () => {}
		};
		Object.assign(window, { __shortcutsLifecycle: control });
		HTMLMediaElement.prototype.play = function (): Promise<void> {
			control.playCalls += 1;
			return new Promise<void>((resolve, reject) => {
				control.resolve = resolve;
				control.reject = () => reject(new Error('private decoder details'));
			});
		};
		HTMLMediaElement.prototype.pause = function () {};
	});
	await page.goto('/demo/player');
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
}

async function settle(page: Page, mode: 'resolve' | 'reject') {
	await page.evaluate((next) => {
		const control = (
			window as unknown as {
				__shortcutsLifecycle: PendingControl;
			}
		).__shortcutsLifecycle;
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

test('k toggles play and pause when focus is outside the player', async ({ page }) => {
	await openPlayer(page);
	await focusBody(page);
	await expect(page.getByTestId('player-status')).toHaveText('Status: selected');

	await page.keyboard.press('k');
	await expect(page.getByTestId('player-status')).toHaveText('Status: loading');
	await expect.poll(() => lifecycleOf(page)).toBe(1);
	await settle(page, 'resolve');
	await fireMediaEvent(page, 'playing');
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');

	await page.getByTestId('seek-storm').focus();
	await page.keyboard.press('k');
	await expect(page.getByTestId('player-status')).toHaveText('Status: paused');

	await page.keyboard.press('k');
	await expect(page.getByTestId('player-status')).toHaveText('Status: loading');
	await expect.poll(() => lifecycleOf(page)).toBe(2);
	await settle(page, 'resolve');
	await fireMediaEvent(page, 'playing');
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
});

test('n and p move to the next and previous track without player focus', async ({ page }) => {
	await openPlayer(page);
	await focusBody(page);
	await expect(page.getByTestId('now-playing')).toContainText('Demo track');

	await page.keyboard.press('n');
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await page.keyboard.press('n');
	await expect(page.getByTestId('now-playing')).toContainText('Third Light');
	await page.keyboard.press('p');
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await expect(page.getByTestId('player-status')).toHaveText('Status: loading');
});

test('? opens the shortcuts dialog listing the full key map', async ({ page }) => {
	await page.goto('/demo/player');
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
	await focusBody(page);

	await page.keyboard.press('?');

	const dialog = page.getByTestId('shortcuts-dialog');
	await expect(dialog).toBeVisible();
	await expect(dialog).toHaveRole('dialog');
	expect(await dialog.locator('kbd').count()).toBeGreaterThanOrEqual(7);
	for (const key of ['k', 'n', 'p', 'j', 'l', 'm', '?']) {
		expect(await dialog.locator('kbd', { hasText: key }).count()).toBeGreaterThanOrEqual(1);
	}
	for (const label of [/play/i, /pause/i, /next/i, /prev/i, /mute/i, /shortcut/i]) {
		await expect(dialog).toContainText(label);
	}
	await expect(dialog).toContainText('10');
});

test('the shortcuts dialog opens from the player bar and closes cleanly', async ({ page }) => {
	await page.goto('/demo/player');
	await expect(page.getByTestId('queue-item')).toHaveCount(3);

	const button = page.getByTestId('shortcuts-button');
	await expect(button).toBeVisible();
	await expect(button).toHaveAccessibleName(/shortcut/i);
	await button.click();
	const dialog = page.getByTestId('shortcuts-dialog');
	await expect(dialog).toBeVisible();

	await page.getByTestId('shortcuts-close').click();
	await expect(dialog).toBeHidden();

	await button.click();
	await expect(dialog).toBeVisible();
	await page.keyboard.press('Escape');
	await expect(dialog).toBeHidden();
	await expect(button).toBeFocused();
});
