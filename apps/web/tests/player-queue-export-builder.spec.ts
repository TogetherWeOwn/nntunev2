import { expect, test, type Page } from '@playwright/test';

async function openQueue(page: Page, delayed = false) {
	await page.route('**/api/demo/audio**', () => {});
	await page.addInitScript((defer) => {
		const pending: { resolve: () => void; reject: () => void }[] = [];
		const calls: string[] = [];
		Object.assign(window, { queueExportProbe: { pending, calls } });
		Object.defineProperty(navigator, 'clipboard', {
			configurable: true,
			value: { writeText: (text: string) => {
				calls.push(text);
				return defer ? new Promise<void>((resolve, reject) => {
					pending.push({ resolve, reject: () => reject(new Error('Denied')) });
				}) : Promise.resolve();
			} }
		});
		HTMLMediaElement.prototype.play = () => new Promise<void>(() => {});
	}, delayed);
	await page.goto('/demo/player');
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
}

test('Blob creation failure reports refusal, never a saved-file claim, and the next copy works', async ({ page }) => {
	await openQueue(page);
	await page.evaluate(() => { URL.createObjectURL = () => { throw new Error('Unavailable'); }; });
	await page.getByTestId('queue-export-download').click();
	await expect(page.getByTestId('queue-export-status')).toContainText('Could not start the download.');
	await expect(page.getByTestId('queue-export-status')).not.toContainText(/saved|downloaded|copied/i);
	await expect(page.locator('a[download="queue.m3u"]')).toHaveCount(0);
	await page.getByTestId('queue-export-copy').click();
	await expect(page.getByTestId('queue-export-status')).toHaveText('Copied queue as text.');
});
